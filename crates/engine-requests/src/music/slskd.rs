//! The slskd (Soulseek) side of music requests. Nothing is built in: the admin connects their own
//! slskd (address, API key, and the folder slskd downloads into as the engine sees it). An
//! approved album request that no Lidarr takes (or every album, when the admin picks slskd as
//! the main backend) becomes a job: search Soulseek, rank the folders (`matcher`), grab the
//! best one, poll the transfers, move the finished folder into `<music root>/Swiftly Import/`
//! and start the scan. The request turns available when OUR library holds the album, matched by
//! MusicBrainz id, exactly as with Lidarr.
//!
//! Jobs live in one setting (`music_requests.slskd.state`) next to the users that failed us.
//! A job that finds nothing or fails is "wanted": it is tried again later with a growing pause
//! (30 min up to a day), and the admin can retry or cancel it from the wanted list.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    AlbumTracks, MusicAlbumHit, MusicAlbumInfo, MusicAvailabilityRepo, MusicRequest,
    MusicRequestFilter, MusicRequestKind,
};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, HeaderProbe, Id, LibraryKind, Result, still_waits};
use serde::{Deserialize, Serialize};

use super::handover::{AWAY, End, Handover, Load};
use super::shelf::Shelf;
use super::{MusicRequests, verify};
use crate::Actor;
use crate::arr::ArrError;
use crate::crypto::Seal;
use crate::mask_key;
use crate::matcher::{
    Rules, Target, TrackTarget, rank, rank_track, search_text, why_not, why_not_track,
};
use crate::net::parse_base_url;
use crate::slskd::{
    SlskdApi, SlskdConnector, SlskdStatus, Transfer, TransferStatus, base_name, user_text,
};

const KEY: &str = "music_requests.slskd";
const STATE_KEY: &str = "music_requests.slskd.state";
const AAD: &[u8] = b"music-slskd";
const NOTE_MAX: usize = 300;
pub(super) const BATCH: u32 = 200;
/// The folders of finished downloads are collected here, inside the music library root (the
/// same name the drop import uses).
pub(super) const STAGING: &str = "Swiftly Import";
/// Pause after a failed call (Unix ms), doubled each time. Short: a failed search of a fresh
/// wish must not sit for minutes (the first try used to wait 30 s, the fifth 8 min).
pub(super) const BACKOFF_FIRST_MS: i64 = 5_000;
pub(super) const BACKOFF_MAX_MS: i64 = 2 * 60_000;
/// A job whose search failed steps back this long, so the next wish gets the next search.
const SEARCH_RETRY_MS: i64 = 5_000;
/// A grab that only waits in the user's queue is given up after this long without a byte.
const QUEUE_MS: i64 = 3 * 3_600_000;
/// A grab the user has begun to send is given up after this long without a byte.
const STALL_MS: i64 = 15 * 60_000;
/// The most one look at a service adds to the time a download stood still. Longer than the usual
/// pause between two looks: the engine was off or the service away, and nobody saw what happened.
pub(super) const LOOK_MS: i64 = 60_000;
/// What a request says while [`State::held`] keeps it from being ordered again.
const HELD: &str = "slskd has not ended the last download of this yet, so nothing new is ordered. Please check slskd";
/// What a request says while a removed slskd leaves its album behind (`has_arrived`).
const ARRIVED: &str = "The album is downloaded already. It goes on once slskd is connected again";
/// A user whose download failed is not asked again for this long.
const BAN_MS: i64 = 12 * 3_600_000;
/// Waits between two tries of a wanted album: first, and the longest.
const WANTED_FIRST_MS: i64 = 30 * 60_000;
const WANTED_MAX_MS: i64 = 24 * 3_600_000;
/// Short pause when slskd answers 429 (it runs one search at a time).
const BUSY_MS: i64 = 60_000;
/// An order whose answer got lost shows up in slskd's list within this time, or never.
const ORDER_GRACE_MS: i64 = 2 * 60_000;
/// A user slskd could not order from (not plainly offline) is not asked again for this long.
const REFUSED_MS: i64 = 3_600_000;
/// Folders tried per search before the album counts as not found.
const GRAB_TRIES: usize = 3;
/// A folder the scan has not turned into the album after this long gets a note.
const UNMATCHED_NOTE_MS: i64 = 6 * 3_600_000;
/// Folders that failed the check wait here, inside slskd's downloads folder, for an admin.
pub(super) const QUARANTINE: &str = "Swiftly Quarantine";
/// Reason code of the quarantine entry that holds the lossy files an upgrade replaced.
const REPLACED: &str = "replaced_by_flac";
const WALK_DEPTH: usize = 5;
const WALK_MAX: usize = 50_000;

/// How to tell the library that a finished album folder arrived.
pub trait ImportTrigger: Send + Sync {
    fn scan(&self, folder: PathBuf);
    /// Is the disk of the library there that holds `folder`? `false`: the library knows folders, but
    /// its own is empty or gone, so whatever is written there lands in a bare mount point.
    fn ready(&self, _folder: &std::path::Path) -> bool {
        true
    }
}

/// What the music requests need to talk to slskd; set with [`MusicRequests::with_slskd`].
#[derive(Clone)]
pub(super) struct SlskdWiring {
    pub connector: Arc<dyn SlskdConnector>,
    pub seal: Seal,
    pub avail: Arc<dyn MusicAvailabilityRepo>,
    pub albums: Arc<dyn MusicAlbumInfo>,
    pub ingest: Arc<dyn ImportTrigger>,
    /// Serializes read-modify-write of the job state.
    pub lock: Arc<Mutex<()>>,
    /// (consecutive failures, no new call before this Unix ms)
    pub backoff: Arc<Mutex<(u32, i64)>>,
    /// Reads the downloaded files before they enter the library (`with_slskd_verify`).
    pub verify: Option<Arc<dyn HeaderProbe>>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Stored {
    url: String,
    /// Sealed API key, hex.
    key: String,
    downloads_dir: String,
    /// `fallback`: slskd takes albums only while no Lidarr is connected. `primary`: always.
    mode: String,
    formats: Vec<String>,
    min_speed_kib: u32,
    enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdView {
    pub url: String,
    pub api_key: String,
    pub downloads_dir: String,
    pub mode: String,
    pub formats: Vec<String>,
    pub min_speed_kib: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlskdInput {
    pub url: String,
    /// Left out or empty: the saved key stays (same address only).
    pub api_key: Option<String>,
    /// The folder slskd downloads into, as a path the engine can read and move from.
    pub downloads_dir: String,
    /// `fallback` (default) or `primary`.
    pub mode: Option<String>,
    /// `flac` and/or `mp3` (320 or VBR V0). Default both.
    pub formats: Option<Vec<String>>,
    /// Peers slower than this (KiB/s) are skipped. Default 0 (any).
    pub min_speed_kib: Option<u32>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlskdProbeInput {
    pub url: String,
    pub api_key: Option<String>,
    /// When given, the answer says whether the engine can read that folder.
    pub downloads_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdProbe {
    pub status: SlskdStatus,
    pub downloads_dir_ok: Option<bool>,
}

/// What one run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SlskdRun {
    pub adopted: usize,
    pub searched: usize,
    pub grabbed: usize,
    pub imported: usize,
    pub finished: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Wanted,
    Downloading,
    Imported,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Wanted => "wanted",
            Stage::Downloading => "downloading",
            Stage::Imported => "imported",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct JobFile {
    /// The Soulseek path.
    name: String,
    size: u64,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Job {
    stage: Stage,
    attempts: u32,
    /// Wanted: no new search before this Unix ms.
    next_at: i64,
    /// Short code of the last problem (`no_results`, `no_match`, `grab_failed`, ...).
    reason: String,
    note: String,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    files: Vec<JobFile>,
    #[serde(default)]
    dest_name: String,
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    progress_at: i64,
    /// When slskd last told about the transfers.
    #[serde(default)]
    seen_at: i64,
    /// How long slskd was seen without a new byte of the album, in ms.
    #[serde(default)]
    quiet_ms: i64,
    /// The part of `quiet_ms` in which the user was already sending.
    #[serde(default)]
    stalled_ms: i64,
    #[serde(default)]
    imported_at: i64,
    /// The tracks as they lie in the library folder after the import.
    #[serde(default)]
    imported: Vec<PathBuf>,
    /// An upgrade: the album is in the library as lossy files only. These are their paths; a
    /// lossless folder that passes the check replaces them.
    #[serde(default)]
    upgrade: Vec<String>,
    /// The order is written down before it is sent. While this is set slskd's answer is not here
    /// (it is still on its way, got lost, or the engine stopped in between), and the ids of the
    /// transfers are looked up in slskd's list instead of ordering a second time.
    #[serde(default)]
    unconfirmed: bool,
    /// The transfers slskd listed for this user before the order: never ours.
    #[serde(default)]
    known: Vec<String>,
    /// Files of the wanted names that lay in slskd's downloads folder before the order: never
    /// ours, so they are copied, not moved, and never deleted.
    #[serde(default)]
    there: Vec<String>,
    /// The finished files are on their way into the library folder.
    #[serde(default)]
    moving: Option<Handover>,
    /// What the request asks for (MusicBrainz id).
    #[serde(default)]
    mbid: String,
    /// Only among the stops: whose download has to end.
    #[serde(default)]
    stop: Option<Stop>,
    created_at: i64,
}

/// Is the wait of a job over? None is longer than a day.
pub(super) fn wait_over(next_at: i64, now: i64) -> bool {
    !still_waits(next_at, now, WANTED_MAX_MS)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Stop {
    request: String,
    /// slskd says that nothing of it runs any more; only its list is not cleared yet.
    ended: bool,
    /// Files of it were listed more than once. From then on nobody can say which transfer is ours,
    /// also when only one is left: none is touched.
    #[serde(default)]
    twins: bool,
}

impl Job {
    /// The job without its grab.
    fn waiting(&self) -> Job {
        Job {
            stage: Stage::Wanted,
            user: None,
            files: Vec::new(),
            bytes: 0,
            seen_at: 0,
            quiet_ms: 0,
            stalled_ms: 0,
            unconfirmed: false,
            known: Vec::new(),
            there: Vec::new(),
            moving: None,
            ..self.clone()
        }
    }

    /// slskd listed the transfers: what they say about progress.
    fn look(&mut self, bytes: u64, sending: bool, now: i64) {
        if bytes > self.bytes {
            self.bytes = bytes;
            (self.quiet_ms, self.stalled_ms) = (0, 0);
        } else if self.seen_at > 0 {
            let quiet = (now - self.seen_at).clamp(0, LOOK_MS);
            self.quiet_ms += quiet;
            if sending {
                self.stalled_ms += quiet;
            }
        }
        self.seen_at = now;
    }

    /// Did this file lie there before the order?
    fn was_there(&self, p: &Path) -> bool {
        self.there.iter().any(|t| Path::new(t) == p)
    }
}

fn runs(s: &TransferStatus) -> bool {
    matches!(s, TransferStatus::Waiting | TransferStatus::InProgress)
}

/// May this transfer be the one ordered for `f`? It was not listed before the order.
fn fits(t: &Transfer, f: &JobFile, job: &Job) -> bool {
    t.filename == f.name && t.size == f.size && !job.known.contains(&t.id)
}

/// Looks the files of an order up among the transfers slskd lists: only what was not listed
/// before the order and has exactly the ordered name and size. One id per file (`None`: not
/// there), and whether a file fits more than one transfer, so nobody can say which is ours.
fn match_order(list: &[Transfer], job: &Job) -> (Vec<Option<String>>, bool) {
    let mut unclear = false;
    let ids = job
        .files
        .iter()
        .map(|f| {
            if f.id.is_some() {
                return f.id.clone();
            }
            let mut found = list.iter().filter(|t| fits(t, f, job));
            let first = found.next()?;
            if found.next().is_some() {
                unclear = true;
                return None;
            }
            Some(first.id.clone())
        })
        .collect();
    (ids, unclear)
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    jobs: BTreeMap<String, Job>,
    /// Grabs nobody wants any more whose transfers slskd still has to cancel. They stay until
    /// slskd did it, however long it is away. The key is made up.
    #[serde(default)]
    stops: BTreeMap<String, Job>,
    /// user -> not asked again before (Unix ms)
    bad_users: BTreeMap<String, i64>,
    /// Folders that failed the check, by their folder name inside the quarantine folder.
    #[serde(default)]
    quarantine: BTreeMap<String, Quarantined>,
    /// Artist requests slskd works on: the key is the artist request's id.
    #[serde(default)]
    discos: BTreeMap<String, Disco>,
    /// The downloads folder of a removed connection: what lies there is not loaded a second time.
    #[serde(default)]
    left: Option<String>,
}

impl State {
    /// May slskd still load this for an earlier order, of this request or of a deleted one? Until
    /// slskd says it has ended or is gone nothing is ordered, or the album would load twice.
    fn held(&self, id: &str, mbid: &str) -> bool {
        self.stops.values().any(|j| {
            let same = |x: &Stop| x.request == id || !mbid.is_empty() && j.mbid == mbid;
            j.stop.as_ref().is_some_and(|x| !x.ended && same(x))
        })
    }

    /// The wanted job whose search is due. `usenet`: what SABnzbd may still load.
    fn due(&self, now: i64, usenet: &HashSet<String>) -> Option<(&String, &Job)> {
        self.jobs
            .iter()
            .filter(|(id, j)| {
                j.stage == Stage::Wanted
                    && wait_over(j.next_at, now)
                    && !self.held(id, &j.mbid)
                    && !usenet.contains(*id)
                    && !usenet.contains(&j.mbid)
            })
            .min_by_key(|(_, j)| j.next_at)
    }
}

/// An artist request that becomes one album request per studio album.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Disco {
    /// The albums are looked up.
    #[serde(default)]
    expanded: bool,
    /// Ids of the album requests that stand for this artist (new ones and earlier ones).
    #[serde(default)]
    children: Vec<String>,
    /// Albums that came into the library, of `total`.
    #[serde(default)]
    ready: u32,
    #[serde(default)]
    total: u32,
    created_at: i64,
}

const MB_AWAY: &str = "MusicBrainz did not answer; the albums are looked up again soon";
/// No artist request asks for more albums than this (a composer has hundreds).
const DISCO_MAX: usize = 100;

/// What an artist request brings, oldest first: the studio albums, which are of the primary type
/// `Album` without any secondary type (live, compilation, remix, soundtrack, ...). Somebody who made
/// none gives the EPs, and without those the other albums. Singles never come along; one release
/// group is taken once.
fn studio_albums(list: &[MusicAlbumHit]) -> Vec<&MusicAlbumHit> {
    for (primary, plain) in [("Album", true), ("EP", true), ("Album", false)] {
        let mut seen = HashSet::new();
        let mut out: Vec<&MusicAlbumHit> = list
            .iter()
            .filter(|a| {
                a.primary_type.as_deref() == Some(primary)
                    && a.secondary_types.is_empty() == plain
                    && seen.insert(a.mbid.to_ascii_lowercase())
            })
            .collect();
        if !out.is_empty() {
            out.sort_by_key(|a| (a.year.is_none(), a.year));
            out.truncate(DISCO_MAX);
            return out;
        }
    }
    Vec::new()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Quarantined {
    request_id: String,
    /// Short code of the check that failed.
    reason: String,
    note: String,
    #[serde(default)]
    user: Option<String>,
    files: u32,
    at: i64,
}

/// One line of the admin's quarantine list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineView {
    /// The folder name; the key for release and delete.
    pub id: String,
    pub request_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub reason: String,
    pub note: String,
    pub user: Option<String>,
    pub files: u32,
    pub at: i64,
}

/// Why an import did not happen.
enum Fail {
    /// A plain problem (folder missing, move failed): back to wanted.
    Msg(String),
    /// The files are not the album: the located files go to quarantine.
    Bad(verify::Bad, Vec<(PathBuf, PathBuf)>),
}

impl From<String> for Fail {
    fn from(s: String) -> Self {
        Fail::Msg(s)
    }
}

impl From<&str> for Fail {
    fn from(s: &str) -> Self {
        Fail::Msg(s.to_owned())
    }
}

/// One line of the admin's wanted list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WantedView {
    pub request_id: String,
    pub title: String,
    pub artist: Option<String>,
    /// `wanted` (waiting for the next search), `downloading` or `imported`.
    pub stage: &'static str,
    pub attempts: u32,
    /// Unix ms of the next search; only while wanted.
    pub next_attempt_at: Option<i64>,
    pub reason: String,
    pub note: String,
    pub user: Option<String>,
}

pub(super) fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(super) fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

pub(super) fn invalid(e: ArrError) -> EngineError {
    EngineError::invalid("slskd", user_text(&e))
}

pub(super) fn cut(s: &str) -> String {
    s.chars().take(NOTE_MAX).collect()
}

/// How long slskd gets to end a cancelled transfer before it is removed from its list.
const CANCEL_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

pub(super) fn wanted_delay(attempts: u32) -> i64 {
    (WANTED_FIRST_MS << attempts.saturating_sub(1).min(6)).min(WANTED_MAX_MS)
}

/// A file or folder name that is safe on every file system.
pub(super) fn safe_name(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let t = t.trim().trim_matches('.').trim().to_owned();
    let t: String = t.chars().take(100).collect();
    if t.is_empty() { "Album".into() } else { t }
}

fn check_dir(path: &str) -> Result<String> {
    let p = path.trim();
    if p.is_empty()
        || p.chars().count() > 500
        || p.chars().any(char::is_control)
        || !Path::new(p).is_absolute()
    {
        return Err(EngineError::invalid(
            "downloadsDir",
            "the full path of slskd's downloads folder",
        ));
    }
    Ok(p.to_owned())
}

fn is_disc(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    ["cd", "disc", "disk"].iter().any(|p| {
        n.strip_prefix(p).is_some_and(|r| {
            r.trim_start_matches([' ', '_', '-', '.'])
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        })
    })
}

/// Every regular file below `root` (no links), as (path, size).
pub(super) fn walk(root: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > WALK_MAX {
                return out;
            }
            let Ok(md) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if md.is_dir() && depth < WALK_DEPTH {
                stack.push((e.path(), depth + 1));
            } else if md.is_file() {
                out.push((e.path(), md.len()));
            }
        }
    }
    out
}

/// The music files below a folder.
pub(super) fn tracks_below(root: &Path) -> Vec<PathBuf> {
    let all = walk(root).into_iter().map(|(p, _)| p);
    all.filter(|p| lossy(p) || lossless(p)).collect()
}

/// The downloaded files of a grab inside slskd's downloads folder: for every wanted file
/// (name and size) the matches, then the one folder (or disc folders below it) that holds them
/// all. Returns (source path, path below the album folder).
fn locate(downloads: &Path, want: &[JobFile]) -> Option<Vec<(PathBuf, PathBuf)>> {
    let all: Vec<(PathBuf, u64)> = walk(downloads)
        .into_iter()
        .filter(|(p, _)| {
            !p.components()
                .any(|c| c.as_os_str() == std::ffi::OsStr::new(QUARANTINE))
        })
        .collect();
    let mut roots: Vec<PathBuf> = Vec::new();
    for (p, _) in &all {
        if let Some(d) = p.parent() {
            roots.push(d.to_path_buf());
            if d.file_name().and_then(|n| n.to_str()).is_some_and(is_disc)
                && let Some(g) = d.parent()
            {
                roots.push(g.to_path_buf());
            }
        }
    }
    roots.sort();
    roots.dedup();
    'roots: for root in roots {
        let mut found = Vec::new();
        for w in want {
            let base = base_name(&w.name);
            let hit = all.iter().find(|(p, size)| {
                *size == w.size
                    && p.file_name().and_then(|n| n.to_str()) == Some(base)
                    && p.parent().is_some_and(|d| {
                        d == root
                            || (d.parent() == Some(root.as_path())
                                && d.file_name().and_then(|n| n.to_str()).is_some_and(is_disc))
                    })
                    && !found.iter().any(|(q, _): &(PathBuf, PathBuf)| q == p)
            });
            let Some((p, _)) = hit else {
                continue 'roots;
            };
            let rel = p.strip_prefix(&root).ok()?.to_path_buf();
            found.push((p.clone(), rel));
        }
        return Some(found);
    }
    None
}

/// Does a removed slskd leave this download behind whole, or on its way into the library?
fn has_arrived(left: Option<&str>, job: &Job) -> bool {
    if job.moving.is_some() {
        return true;
    }
    if job.stage != Stage::Downloading || job.files.is_empty() {
        return false;
    }
    match left.map(Path::new).filter(|d| d.is_dir()) {
        Some(d) => locate(d, &job.files).is_some(),
        None => job.bytes >= job.files.iter().map(|f| f.size).sum::<u64>(),
    }
}

/// Deletes what a cancelled transfer left half written inside slskd's downloads folder: files of
/// the wanted name in a folder of the remote folder's name, smaller than the wanted file and not
/// there before the order; then the folders that are left empty. A whole file always stays, and
/// so do links and anything else.
fn remove_halves(downloads: &Path, files: &[JobFile], job: &Job) {
    let all = walk(downloads);
    let mut dirs: Vec<PathBuf> = Vec::new();
    for f in files {
        let mut parts = f.name.rsplit(['\\', '/']);
        let (Some(base), Some(folder)) = (parts.next(), parts.next()) else {
            continue;
        };
        for (p, size) in &all {
            let Some(dir) = p.parent() else { continue };
            if dir != downloads
                && p.file_name().and_then(|n| n.to_str()) == Some(base)
                && dir.file_name().and_then(|n| n.to_str()) == Some(folder)
                && *size < f.size
                && !job.was_there(p)
                && !p
                    .components()
                    .any(|c| c.as_os_str() == std::ffi::OsStr::new(QUARANTINE))
                && std::fs::remove_file(p).is_ok()
            {
                dirs.push(dir.to_path_buf());
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    for d in dirs {
        // `remove_dir` only removes an empty folder: a cover or another album's file stays.
        let _ = std::fs::remove_dir(&d);
    }
}

/// The files in slskd's downloads folder that carry a wanted name already.
fn lying_there(downloads: &Path, files: &[(String, u64)]) -> Vec<String> {
    let names: std::collections::HashSet<&str> = files.iter().map(|(n, _)| base_name(n)).collect();
    walk(downloads)
        .into_iter()
        .filter(|(p, _)| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| names.contains(n))
        })
        .map(|(p, _)| p.to_string_lossy().into_owned())
        .collect()
}

pub(super) const LOSSLESS: [&str; 7] = ["flac", "wav", "aiff", "aif", "ape", "wv", "alac"];
pub(super) const LOSSY: [&str; 7] = ["mp3", "ogg", "opus", "aac", "m4a", "wma", "mp2"];

pub(super) fn ext(p: &Path) -> Option<String> {
    p.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// A file that is known to be lossy (an unknown kind never counts: it is not replaced).
fn lossy(p: &Path) -> bool {
    ext(p).is_some_and(|e| LOSSY.contains(&e.as_str()))
}

/// A file that is known to be lossless.
pub(super) fn lossless(p: &Path) -> bool {
    ext(p).is_some_and(|e| LOSSLESS.contains(&e.as_str()))
}

/// Moves a file; across file systems it is copied and the source removed.
pub(super) fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::remove_file(from)
}

/// Moves a file of a grab; one that is not ours is copied and stays.
fn take_file(from: &Path, to: &Path, ours: bool) -> std::io::Result<()> {
    if ours {
        return move_file(from, to);
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::copy(from, to).map(|_| ())
}

impl MusicRequests {
    /// Connects the slskd side. Without it the admin routes answer not found and no request is
    /// ever taken by slskd.
    #[must_use]
    pub fn with_slskd(
        mut self,
        connector: Arc<dyn SlskdConnector>,
        seal: Seal,
        avail: Arc<dyn MusicAvailabilityRepo>,
        albums: Arc<dyn MusicAlbumInfo>,
        ingest: Arc<dyn ImportTrigger>,
    ) -> Self {
        self.slskd = Some(SlskdWiring {
            connector,
            seal,
            avail,
            albums,
            ingest,
            lock: Arc::new(Mutex::new(())),
            backoff: Arc::new(Mutex::new((0, 0))),
            verify: None,
        });
        self
    }

    /// Finished downloads are read (count, length, format, tags) before they enter the library;
    /// a folder that is not the album goes to quarantine. Without it nothing is checked.
    #[must_use]
    pub fn with_slskd_verify(mut self, probe: Arc<dyn HeaderProbe>) -> Self {
        if let Some(w) = self.slskd.as_mut() {
            w.verify = Some(probe);
        }
        self
    }

    fn sw(&self) -> Result<&SlskdWiring> {
        self.slskd.as_ref().ok_or(EngineError::NotFound)
    }

    fn slskd_admin(&self, a: &Actor) -> Result<&SlskdWiring> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.sw()
    }

    fn slskd_stored(&self) -> Result<Option<Stored>> {
        Ok(self
            .c
            .settings
            .get(KEY)?
            .and_then(|v| serde_json::from_value(v).ok()))
    }

    fn slskd_open_key(w: &SlskdWiring, s: &Stored) -> Option<String> {
        from_hex(&s.key).and_then(|b| w.seal.open(&b, AAD))
    }

    fn slskd_view(w: &SlskdWiring, s: &Stored) -> SlskdView {
        SlskdView {
            url: s.url.clone(),
            api_key: Self::slskd_open_key(w, s).map_or_else(String::new, |k| mask_key(&k)),
            downloads_dir: s.downloads_dir.clone(),
            mode: s.mode.clone(),
            formats: s.formats.clone(),
            min_speed_kib: s.min_speed_kib,
            enabled: s.enabled,
        }
    }

    /// Admin only: the saved connection, if any.
    pub fn slskd_get(&self, a: &Actor) -> Result<Option<SlskdView>> {
        let w = self.slskd_admin(a)?;
        Ok(self.slskd_stored()?.map(|s| Self::slskd_view(w, &s)))
    }

    /// Admin only: saves the connection. The first save needs a key; later ones keep the saved
    /// key while the address stays the same.
    pub fn slskd_save(&self, a: &Actor, i: SlskdInput) -> Result<SlskdView> {
        let w = self.slskd_admin(a)?;
        let url = parse_base_url(&i.url)
            .map_err(|m| EngineError::invalid("url", m))?
            .to_string();
        let url = url.trim_end_matches('/').to_owned();
        let dir = check_dir(&i.downloads_dir)?;
        if !Path::new(&dir).is_dir() {
            return Err(EngineError::invalid(
                "downloadsDir",
                "the engine can not see this folder: mount slskd's downloads folder into it",
            ));
        }
        let mode = match i.mode.as_deref().map(str::trim) {
            None | Some("") | Some("fallback") => "fallback",
            Some("primary") => "primary",
            Some(_) => return Err(EngineError::invalid("mode", "fallback or primary")),
        }
        .to_owned();
        let mut formats: Vec<String> = Vec::new();
        for f in i
            .formats
            .unwrap_or_else(|| vec!["flac".into(), "mp3".into()])
        {
            let f = f.trim().to_ascii_lowercase();
            if !matches!(f.as_str(), "flac" | "mp3") {
                return Err(EngineError::invalid("formats", "flac or mp3"));
            }
            if !formats.contains(&f) {
                formats.push(f);
            }
        }
        if formats.is_empty() {
            return Err(EngineError::invalid("formats", "pick at least one format"));
        }
        let min_speed_kib = i.min_speed_kib.unwrap_or(0);
        if min_speed_kib > 100_000 {
            return Err(EngineError::invalid("minSpeedKib", "up to 100000"));
        }
        let old = self.slskd_stored()?;
        let typed = i
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let key_blob = match (typed, &old) {
            (Some(k), _) => {
                if k.chars().count() > 200 || k.chars().any(char::is_control) {
                    return Err(EngineError::invalid("apiKey", "not a slskd key"));
                }
                to_hex(&w.seal.seal(k, AAD))
            }
            (None, Some(o)) if o.url == url => o.key.clone(),
            _ => return Err(EngineError::invalid("apiKey", "enter the API key")),
        };
        if old.is_none() {
            let now = self.now();
            self.edit(w, |s| Self::connected_anew(s, now))?;
        }
        let s = Stored {
            url,
            key: key_blob,
            downloads_dir: dir,
            mode,
            formats,
            min_speed_kib,
            enabled: i.enabled.unwrap_or(true),
        };
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())?;
        *w.backoff.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        if s.enabled {
            self.songs_again()?;
        }
        Ok(Self::slskd_view(w, &s))
    }

    /// slskd brings single songs, which nobody did before: what failed only for that goes on. Of
    /// several requests for one song the newest comes back.
    fn songs_again(&self) -> Result<()> {
        let mut songs = Vec::new();
        for page in 0.. {
            let l = self.c.repo.list(&MusicRequestFilter {
                state: Some(RequestState::Failed),
                limit: BATCH,
                offset: page * BATCH,
                ..Default::default()
            })?;
            let last = l.len() < BATCH as usize;
            songs.extend(l.into_iter().filter(|r| {
                r.kind == MusicRequestKind::Track
                    && r.error.as_deref() == Some(super::NO_SINGLE_SONGS)
            }));
            if last {
                break;
            }
        }
        for mut r in songs {
            if r.approved_by.is_none() {
                // Refused when it was asked for: nobody has freed it yet.
                r.state = RequestState::Pending;
                r.updated_at = self.now();
            } else {
                self.step(&mut r, &RequestEvent::Retry)?;
            }
            r.error = None;
            if self.c.repo.update_if_state(&r, RequestState::Failed)? {
                self.emit(r.id);
            }
        }
        Ok(())
    }

    /// A connection is saved where there was none. What an earlier one left behind holds nothing back
    /// (meanwhile another service may have had the album), and only transfers whose id was saved are
    /// still ended: by their name alone somebody else's could be taken for ours.
    fn connected_anew(s: &mut State, now: i64) {
        let unsure: Vec<(String, Job)> = s
            .jobs
            .iter()
            .filter(|(_, j)| j.stage == Stage::Downloading && j.unconfirmed)
            .map(|(id, j)| (id.clone(), j.clone()))
            .collect();
        for (id, job) in unsure {
            Self::to_stop(s, &id, &job);
            let mut j = job.waiting();
            j.next_at = now;
            j.reason = "order_lost".into();
            j.note = "The order did not reach slskd; the album is searched again".into();
            s.jobs.insert(id, j);
        }
        s.stops.retain(|_, j| {
            j.files.retain(|f| f.id.is_some());
            j.unconfirmed = false;
            if let Some(x) = &mut j.stop {
                x.ended = true;
            }
            !j.files.is_empty()
        });
    }

    /// Without a saved connection nobody sees slskd any more, so nothing waits for it. One that is
    /// switched off or does not answer is still there.
    fn slskd_gone(&self) -> Result<bool> {
        Ok(self.slskd_stored()?.is_none())
    }

    /// What a removed slskd worked on goes to the services that are left; without one it waits. An
    /// album that has arrived or is half taken over stays: a second service would load it twice. The
    /// request goes first: after a stop in between the next round does the rest.
    async fn let_go(&self, w: &SlskdWiring) -> Result<()> {
        if !self.slskd_gone()? || !(self.lidarr_live() || self.usenet_is_live()) {
            return Ok(());
        }
        self.hand_over(w).await
    }

    async fn hand_over(&self, w: &SlskdWiring) -> Result<()> {
        let st = self.state()?;
        for (id, job) in &st.jobs {
            if job.stage == Stage::Imported {
                continue;
            }
            let (left, j) = (st.left.clone(), job.clone());
            let here = tokio::task::spawn_blocking(move || has_arrived(left.as_deref(), &j))
                .await
                .unwrap_or(true);
            if here {
                if let Ok(rid) = id.parse() {
                    self.s_note(rid, ARRIVED)?;
                }
                continue;
            }
            self.give_back(id)?;
            self.edit(w, |s| {
                if let Some(job) = s.jobs.remove(id) {
                    Self::to_stop(s, id, &job);
                }
            })?;
        }
        // An artist whose albums are requested already is followed through them, and for Usenet alone
        // the albums are still looked up here.
        let stays = self.usenet_is_live() && !self.lidarr_live();
        for (id, _) in st.discos.iter().filter(|(_, d)| !d.expanded && !stays) {
            self.give_back(id)?;
            self.edit(w, |s| s.discos.remove(id))?;
        }
        Ok(())
    }

    /// Removes the connection. Its albums wait for another service or go over to it at once, and what
    /// slskd still loads of them is stopped while the key is known: nobody could end it later, and
    /// the album would be loaded twice, also by a service that is connected much later. Without an
    /// answer the connection goes all the same.
    pub async fn slskd_remove(&self, a: &Actor) -> Result<()> {
        let w = self.slskd_admin(a)?.clone();
        let Some(_round) = self.round_soon(KEY).await else {
            // Switched off, the round that runs orders nothing more and ends soon.
            if let Some(mut s) = self.slskd_stored()? {
                s.enabled = false;
                let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
                self.c.settings.set(KEY, v, self.now())?;
            }
            return Err(EngineError::Conflict {
                code: "service_busy",
                message: "Die Suche in slskd läuft noch, neue Suchen sind jetzt ausgeschaltet. Trenn es in einer Minute noch mal.".into(),
            });
        };
        // Also a connection that is switched off: what it was asked for before still loads.
        if let Some(s) = self.slskd_stored()?
            && let Some(key) = Self::slskd_open_key(&w, &s)
        {
            self.edit(&w, |st| st.left = Some(s.downloads_dir.clone()))?;
            self.hand_over(&w).await?;
            if let Ok(api) = w.connector.connect(&s.url, &key) {
                let _ =
                    tokio::time::timeout(super::GOODBYE, self.run_stops(&w, api.as_ref())).await;
            }
        }
        self.slskd_delete(a)
    }

    /// Admin only: removes the connection. The next round gives its albums to the other services;
    /// without one they stay in the wanted list and wait. Downloads that should still end no longer
    /// keep their album from anybody.
    pub fn slskd_delete(&self, a: &Actor) -> Result<()> {
        let w = self.slskd_admin(a)?;
        if let Some(old) = self.slskd_stored()? {
            self.edit(w, |s| s.left = Some(old.downloads_dir))?;
        }
        self.c.settings.remove(KEY)
    }

    /// Admin only: asks slskd who it is and whether it is on the network. Without a typed key
    /// the saved one is used, but only for the saved address.
    pub async fn slskd_probe(&self, a: &Actor, i: SlskdProbeInput) -> Result<SlskdProbe> {
        let w = self.slskd_admin(a)?;
        let url = parse_base_url(&i.url)
            .map_err(|m| EngineError::invalid("url", m))?
            .to_string();
        let url = url.trim_end_matches('/').to_owned();
        let typed = i
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let key = match typed {
            Some(k) => k.to_owned(),
            None => self
                .slskd_stored()?
                .filter(|s| s.url == url)
                .and_then(|s| Self::slskd_open_key(w, &s))
                .ok_or_else(|| EngineError::invalid("apiKey", "enter the API key"))?,
        };
        let api = w.connector.connect(&url, &key).map_err(invalid)?;
        let status = api.status().await.map_err(invalid)?;
        let downloads_dir_ok = i
            .downloads_dir
            .as_deref()
            .map(|d| check_dir(d).is_ok() && Path::new(d.trim()).is_dir());
        Ok(SlskdProbe {
            status,
            downloads_dir_ok,
        })
    }

    // ---- state ----

    fn state(&self) -> Result<State> {
        Ok(self
            .c
            .settings
            .get(STATE_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Read, change and write the job state as one step.
    fn edit<R>(&self, w: &SlskdWiring, f: impl FnOnce(&mut State) -> R) -> Result<R> {
        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = self.state()?;
        let r = f(&mut s);
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(STATE_KEY, v, self.now())?;
        Ok(r)
    }

    /// Replaces a job, only while it still exists (an admin may have cancelled it meanwhile).
    /// `false`: it is gone.
    fn put_job(&self, w: &SlskdWiring, id: &str, job: Job) -> Result<bool> {
        self.edit(w, |s| match s.jobs.get_mut(id) {
            Some(j) if j.created_at == job.created_at => {
                *j = job;
                true
            }
            _ => false,
        })
    }

    /// The saved connection when it is on and its key opens.
    fn slskd_live(&self, w: &SlskdWiring) -> Option<(Stored, String)> {
        let s = self.slskd_stored().ok().flatten()?;
        if !s.enabled {
            return None;
        }
        let k = Self::slskd_open_key(w, &s)?;
        Some((s, k))
    }

    fn s_blocked(w: &SlskdWiring, now: i64) -> bool {
        w.backoff.lock().unwrap_or_else(|e| e.into_inner()).1 > now
    }

    fn s_ok(w: &SlskdWiring) {
        *w.backoff.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
    }

    fn s_fail(w: &SlskdWiring, now: i64) {
        let mut b = w.backoff.lock().unwrap_or_else(|e| e.into_inner());
        let n = b.0.saturating_add(1);
        let wait = (BACKOFF_FIRST_MS << n.saturating_sub(1).min(10)).min(BACKOFF_MAX_MS);
        *b = (n, now + wait);
    }

    /// Does slskd take this approved request?
    pub(super) fn slskd_takes(&self, w: &SlskdWiring, r: &MusicRequest) -> bool {
        match r.kind {
            // The discography: one album request per studio album, each through the album path,
            // which may also be Usenet's. Lidarr brings whole artists itself.
            MusicRequestKind::Artist => match self.slskd_live(w) {
                Some((s, _)) => s.mode == "primary" || !self.lidarr_live(),
                None => self.usenet_is_live() && !self.lidarr_live(),
            },
            // Lidarr refuses single tracks, so with slskd on they go there in both modes
            // of getting music.
            MusicRequestKind::Track => self.slskd_live(w).is_some(),
            MusicRequestKind::Album => match self.slskd_live(w) {
                Some((s, _)) => s.mode == "primary" || !self.lidarr_live(),
                None => false,
            },
        }
    }

    /// Does the library already hold what the request asks for? An album only when it is whole.
    async fn in_library(&self, w: &SlskdWiring, r: &MusicRequest) -> Result<bool> {
        match r.kind {
            MusicRequestKind::Track => w.avail.track_in_library(&r.mbid),
            _ => Ok(self.shelf(w.avail.as_ref(), &r.mbid).await? == Shelf::Whole),
        }
    }

    /// Writes a note on an open request (shown to admins as its `error`).
    fn s_note(&self, id: Id, text: &str) -> Result<()> {
        let mut r = match self.c.repo.get(id) {
            Ok(r) => r,
            Err(EngineError::NotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        let was = r.state;
        if !matches!(was, RequestState::Approved | RequestState::Processing) {
            return Ok(());
        }
        let text = cut(text);
        if r.error.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        r.error = Some(text);
        r.updated_at = self.now();
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(id);
        }
        Ok(())
    }

    /// The paths of the album's files when the library holds it as lossy files only and a
    /// lossless replacement can be checked and imported; else empty.
    fn lossy_copy(&self, w: &SlskdWiring, r: &MusicRequest) -> Vec<String> {
        let flac = self
            .slskd_live(w)
            .is_some_and(|(s, _)| s.formats.iter().any(|f| f == "flac"));
        if !flac || w.verify.is_none() {
            return Vec::new();
        }
        let files = w.avail.album_files(&r.mbid).unwrap_or_default();
        if !files.is_empty() && files.iter().all(|f| lossy(f)) {
            files
                .into_iter()
                .map(|f| f.to_string_lossy().into_owned())
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Does the library hold a lossless file of the album?
    fn has_lossless(&self, w: &SlskdWiring, mbid: &str) -> bool {
        w.avail
            .album_files(mbid)
            .unwrap_or_default()
            .iter()
            .any(|f| ext(f).is_some_and(|e| LOSSLESS.contains(&e.as_str())))
    }

    /// An approved album request that slskd takes becomes a job and counts as sent. `None`:
    /// not ours (Lidarr or nobody handles it).
    pub(super) async fn slskd_adopt(&self, r: &MusicRequest) -> Result<Option<MusicRequest>> {
        let Some(w) = self.slskd.clone() else {
            return Ok(None);
        };
        if r.state != RequestState::Approved || !self.slskd_takes(&w, r) {
            return Ok(None);
        }
        let now = self.now();
        let key = r.id.to_string();
        if r.kind == MusicRequestKind::Artist {
            return self.disco_adopt(&w, r, &key);
        }
        let mut upgrade = if r.kind == MusicRequestKind::Album {
            self.lossy_copy(&w, r)
        } else {
            Vec::new()
        };
        // Single songs are no album that waits for a better copy.
        if !upgrade.is_empty() && self.shelf(w.avail.as_ref(), &r.mbid).await? == Shelf::Songs {
            upgrade.clear();
        }
        let note = if upgrade.is_empty() {
            "Waiting for the first Soulseek search".to_owned()
        } else {
            "The album is in the library as MP3; waiting for a FLAC search".to_owned()
        };
        self.edit(&w, |s| {
            s.jobs.entry(key.clone()).or_insert(Job {
                stage: Stage::Wanted,
                attempts: 0,
                next_at: now,
                reason: "queued".into(),
                note: note.clone(),
                user: None,
                quality: None,
                files: Vec::new(),
                dest_name: String::new(),
                bytes: 0,
                progress_at: now,
                seen_at: 0,
                quiet_ms: 0,
                stalled_ms: 0,
                imported_at: 0,
                imported: Vec::new(),
                upgrade: upgrade.clone(),
                unconfirmed: false,
                known: Vec::new(),
                there: Vec::new(),
                moving: None,
                mbid: r.mbid.clone(),
                stop: None,
                created_at: now,
            });
        })?;
        let mut r = r.clone();
        self.step(&mut r, &RequestEvent::Sent)?;
        r.error = Some(note);
        if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
            self.edit(&w, |s| s.jobs.remove(&key))?;
            return Ok(Some(self.c.repo.get(r.id)?));
        }
        self.emit(r.id);
        Ok(Some(r))
    }

    /// An approved artist request counts as sent; its albums are looked up in the next round.
    fn disco_adopt(
        &self,
        w: &SlskdWiring,
        r: &MusicRequest,
        key: &str,
    ) -> Result<Option<MusicRequest>> {
        let now = self.now();
        self.edit(w, |s| {
            s.discos.entry(key.to_owned()).or_insert(Disco {
                created_at: now,
                ..Disco::default()
            });
        })?;
        let mut r = r.clone();
        self.step(&mut r, &RequestEvent::Sent)?;
        r.error = Some("Looking up the albums of the artist".into());
        if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
            self.edit(w, |s| s.discos.remove(key))?;
            return Ok(Some(self.c.repo.get(r.id)?));
        }
        self.emit(r.id);
        Ok(Some(r))
    }

    /// How much of each artist is in the library, in percent, by request id.
    pub(super) fn disco_percent(&self) -> HashMap<String, u32> {
        let discos = self.state().map(|s| s.discos).unwrap_or_default();
        discos
            .into_iter()
            .filter(|(_, d)| d.total > 0)
            .map(|(id, d)| (id, d.ready.min(d.total) * 100 / d.total))
            .collect()
    }

    /// Is slskd connected and switched on?
    pub(super) fn slskd_is_live(&self) -> bool {
        self.slskd
            .as_ref()
            .is_some_and(|w| self.slskd_live(w).is_some())
    }

    /// The order rule slskd -> Usenet: removes the wanted jobs that came back empty `tries`
    /// times and that `wanted` accepts (albums), and returns their request ids. Jobs in a
    /// download are never taken away.
    pub(super) fn slskd_hand_over(
        &self,
        tries: u32,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<String>> {
        let Some(w) = self.slskd.clone() else {
            return Ok(Vec::new());
        };
        let gone = self.slskd_gone()?;
        self.edit(&w, |s| {
            let ids: Vec<String> = s
                .jobs
                .iter()
                .filter(|(id, j)| j.stage == Stage::Wanted && j.attempts >= tries && wanted(id))
                .filter(|(id, j)| gone || !s.held(id, &j.mbid))
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                s.jobs.remove(id);
            }
            ids
        })
    }

    /// May slskd still load this for an earlier order? Then no other service gets it, and the
    /// request says why.
    pub(super) fn slskd_holds(&self, r: &MusicRequest) -> Result<bool> {
        let held = self.slskd.is_some()
            && !self.slskd_gone()?
            && self.state()?.held(&r.id.to_string(), &r.mbid);
        if held {
            self.s_note(r.id, HELD)?;
        }
        Ok(held)
    }

    /// The wanted jobs whose turn it is and which have to wait for the end of an old download.
    fn note_held(&self, w: &SlskdWiring) -> Result<()> {
        let (st, now, usenet) = (self.state()?, self.now(), self.usenet_held()?);
        let gone = self.slskd_gone()?;
        for (id, job) in &st.jobs {
            if job.stage != Stage::Wanted || !wait_over(job.next_at, now) {
                continue;
            }
            let why = if !gone && st.held(id, &job.mbid) {
                HELD
            } else if usenet.contains(id) || usenet.contains(&job.mbid) {
                super::usenet::HELD
            } else {
                continue;
            };
            if job.reason != "still_loading" || job.note != why {
                let mut j = job.clone();
                j.reason = "still_loading".into();
                j.note = why.into();
                self.put_job(w, id, j)?;
            }
            if let Ok(rid) = id.parse() {
                self.s_note(rid, why)?;
            }
        }
        Ok(())
    }

    /// Ids of the requests slskd works on (Lidarr's sync leaves them alone).
    pub(super) fn slskd_job_ids(&self) -> std::collections::HashSet<String> {
        let mut ids: std::collections::HashSet<String> = self
            .state()
            .map(|s| s.jobs.into_keys().chain(s.discos.into_keys()).collect())
            .unwrap_or_default();
        ids.extend(self.usenet_job_ids());
        ids
    }

    // ---- the run ----

    /// One round: take new approved requests, follow downloads, import finished ones, finish
    /// what the library has, and start at most one search.
    pub async fn slskd_run(&self) -> Result<SlskdRun> {
        let mut run = SlskdRun::default();
        if !self.enabled() {
            return Ok(run);
        }
        let Some(w) = self.slskd.clone() else {
            return Ok(run);
        };
        let Some(_round) = self.round(KEY) else {
            return Ok(run);
        };
        self.let_go(&w).await?;
        for r in self.c.repo.list(&MusicRequestFilter {
            state: Some(RequestState::Approved),
            limit: BATCH,
            ..Default::default()
        })? {
            if self.slskd_adopt(&r).await?.is_some() {
                run.adopted += 1;
            }
        }
        self.disco_expand(&w).await?;
        let now = self.now();
        let live = self.slskd_live(&w);
        let api = match &live {
            Some((s, k)) if !Self::s_blocked(&w, now) => w.connector.connect(&s.url, k).ok(),
            _ => None,
        };
        if let Some(api) = api.as_deref() {
            self.run_stops(&w, api).await?;
        }
        run.finished += self.slskd_settle(&w, api.as_deref()).await?;
        self.note_held(&w)?;
        let (Some((cfg, _)), Some(api)) = (live, api) else {
            return Ok(run);
        };
        let st = self.state()?;
        for (id, job) in &st.jobs {
            if job.stage == Stage::Downloading {
                match self.poll_job(&w, &cfg, api.as_ref(), id, job).await? {
                    Poll::Imported => run.imported += 1,
                    Poll::Stop => return Ok(run),
                    Poll::Go => {}
                }
            }
        }
        let st = self.state()?;
        let now = self.now();
        if let Some((id, job)) = st.due(now, &self.usenet_held()?) {
            run.searched += 1;
            if self
                .search_job(&w, &cfg, api.as_ref(), id, job, &st)
                .await?
            {
                run.grabbed += 1;
            }
        }
        Ok(run)
    }

    /// Is a round worth running now: an approved request waits to be taken (by slskd, Usenet or
    /// Lidarr), or a wanted job's next search is due. The loop asks this on every request change, so a fresh wish is
    /// searched at once instead of at the next 30 s tick.
    pub fn wants_round(&self) -> bool {
        let anybody = self.slskd.is_some() || self.usenet.is_some() || self.lidarr.is_some();
        if !anybody || !self.enabled() {
            return false;
        }
        let approved = self
            .c
            .repo
            .list(&MusicRequestFilter {
                state: Some(RequestState::Approved),
                limit: 1,
                ..Default::default()
            })
            .is_ok_and(|l| !l.is_empty());
        let now = self.now();
        approved
            || self.slskd.is_some()
                && self
                    .usenet_held()
                    .is_ok_and(|u| self.state().is_ok_and(|st| st.due(now, &u).is_some()))
    }

    /// Both backends in one round (the loop calls this): slskd first, so what it takes is no
    /// longer approved when Lidarr looks.
    pub async fn backends_run(&self) -> Result<(super::LidarrRun, SlskdRun)> {
        let s = self.slskd_run().await?;
        // Usenet takes what slskd gave up on; its trouble never stops Lidarr's round.
        if let Err(e) = self.usenet_run().await {
            tracing::warn!(error = %e, "music requests: the Usenet round failed");
        }
        let l = self.lidarr_run().await?;
        Ok((l, s))
    }

    /// Admin only: the same round on demand.
    pub async fn slskd_run_now(&self, a: &Actor) -> Result<SlskdRun> {
        self.slskd_admin(a)?;
        self.slskd_run().await
    }

    /// Looks up the albums of every artist request that waits for it and makes one approved
    /// album request per studio album (same person, same approval; for the limit of the person the
    /// artist stays one request). An album the library holds by half or more is skipped: it may be
    /// another edition, or a song is gone, and nobody asked for that album itself. One that is
    /// already requested, by anybody, is not requested twice but counts for this artist. The album
    /// requests then take the usual path through slskd or Usenet.
    async fn disco_expand(&self, w: &SlskdWiring) -> Result<()> {
        let st = self.state()?;
        for (id, d) in &st.discos {
            if d.expanded {
                continue;
            }
            let Some(parent) = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok()) else {
                continue; // settle drops the entry
            };
            if !matches!(
                parent.state,
                RequestState::Approved | RequestState::Processing
            ) {
                continue;
            }
            let detail = match w.albums.artist_albums(&parent.mbid).await {
                Ok(Some(d)) => d,
                Ok(None) => {
                    self.disco_end(w, parent, false, "MusicBrainz does not know this artist")?;
                    continue;
                }
                Err(_) => {
                    self.s_note(parent.id, MB_AWAY)?;
                    continue;
                }
            };
            let studio = studio_albums(&detail.albums);
            if studio.is_empty() {
                self.disco_end(
                    w,
                    parent,
                    false,
                    "MusicBrainz lists no studio album of this artist",
                )?;
                continue;
            }
            let now = self.now();
            let mut wanted = Vec::new();
            let mut songs = HashSet::new();
            let mut later = false;
            for a in studio {
                match self.shelf(w.avail.as_ref(), &a.mbid).await? {
                    Shelf::Whole | Shelf::Mostly => continue,
                    Shelf::Later => {
                        later = true;
                        break;
                    }
                    Shelf::Songs => {
                        songs.insert(a.mbid.to_ascii_lowercase());
                    }
                    Shelf::Nothing => {}
                }
                wanted.push(MusicRequest {
                    id: super::new_id(),
                    user_id: parent.user_id,
                    kind: MusicRequestKind::Album,
                    mbid: a.mbid.to_ascii_lowercase(),
                    title: cut(&a.title),
                    artist: Some(detail.artist.name.clone()),
                    state: RequestState::Approved,
                    approved_by: parent.approved_by,
                    created_at: now,
                    updated_at: now,
                    error: None,
                });
            }
            if later {
                self.s_note(parent.id, MB_AWAY)?;
                continue;
            }
            if wanted.is_empty() {
                // Every album is in the library already.
                self.disco_end(w, parent, true, "")?;
                continue;
            }
            // Before they exist, so that none ever counts for the person.
            self.log_brought(parent.user_id, &wanted)?;
            let mut children = Vec::new();
            for child in &wanted {
                let made = if songs.contains(&child.mbid) {
                    self.c.repo.insert_again(child)?
                } else {
                    self.c.repo.insert_unique(child)?
                };
                let id = match made {
                    None => {
                        self.emit(child.id);
                        child.id
                    }
                    Some(old) => old.id,
                };
                children.push(id.to_string());
            }
            self.edit(w, |s| {
                if let Some(d) = s.discos.get_mut(id) {
                    d.expanded = true;
                    d.children = children;
                }
            })?;
        }
        Ok(())
    }

    /// Ends an artist request without any album left to wait for: available (the library holds
    /// the albums) or failed with the reason.
    fn disco_end(
        &self,
        w: &SlskdWiring,
        mut r: MusicRequest,
        available: bool,
        why: &str,
    ) -> Result<()> {
        let was = r.state;
        let key = r.id.to_string();
        if available {
            self.step(&mut r, &RequestEvent::Library(Have::All))?;
            r.error = None;
        } else {
            self.step(&mut r, &RequestEvent::SendFailed)?;
            r.error = Some(cut(why));
        }
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(r.id);
        }
        self.edit(w, |s| s.discos.remove(&key))?;
        Ok(())
    }

    /// Follows the album requests of every artist request: when all of them have ended the
    /// artist request is available (all albums in the library), partly available or failed.
    fn disco_settle(&self, w: &SlskdWiring, st: &State) -> Result<usize> {
        let mut done = 0;
        for (id, d) in &st.discos {
            let Some(mut r) = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok()) else {
                self.edit(w, |s| s.discos.remove(id))?;
                continue;
            };
            if !matches!(r.state, RequestState::Approved | RequestState::Processing) {
                self.edit(w, |s| s.discos.remove(id))?;
                continue;
            }
            if !d.expanded {
                continue;
            }
            let kids: Vec<Option<RequestState>> = d
                .children
                .iter()
                .map(|c| {
                    c.parse::<Id>()
                        .ok()
                        .and_then(|i| self.c.repo.get(i).ok())
                        .map(|k| k.state)
                })
                .collect();
            let total = kids.len();
            let ready = kids
                .iter()
                .filter(|k| **k == Some(RequestState::Available))
                .count();
            let open = kids.iter().any(|k| {
                matches!(
                    k,
                    Some(
                        RequestState::Pending
                            | RequestState::Approved
                            | RequestState::Processing
                            | RequestState::PartiallyAvailable
                    )
                )
            });
            if open {
                self.s_note(
                    r.id,
                    &format!("{ready} of {total} albums are in the library"),
                )?;
                let now = (ready as u32, total as u32);
                if now != (d.ready, d.total) {
                    self.edit(w, |s| {
                        if let Some(x) = s.discos.get_mut(id) {
                            (x.ready, x.total) = now;
                        }
                    })?;
                }
                continue;
            }
            let was = r.state;
            if ready == 0 {
                self.step(&mut r, &RequestEvent::SendFailed)?;
                r.error = Some(format!("None of the {total} albums could be fetched"));
            } else {
                let have = if ready == total {
                    Have::All
                } else {
                    Have::Some
                };
                self.step(&mut r, &RequestEvent::Library(have))?;
                r.error = (ready < total)
                    .then(|| format!("{ready} of {total} albums are in the library"));
            }
            if self.c.repo.update_if_state(&r, was)? {
                self.emit(r.id);
                done += 1;
            }
            self.edit(w, |s| s.discos.remove(id))?;
        }
        Ok(done)
    }

    /// Drops jobs whose request is gone or over, finishes those the library already has.
    async fn slskd_settle(&self, w: &SlskdWiring, api: Option<&dyn SlskdApi>) -> Result<usize> {
        let st = self.state()?;
        let mut done = self.disco_settle(w, &st)?;
        for (id, job) in &st.jobs {
            let rid: Option<Id> = id.parse().ok();
            let req = rid.and_then(|i| self.c.repo.get(i).ok());
            let Some(mut r) = req else {
                self.drop_job(w, api, id, job).await;
                continue;
            };
            if !matches!(r.state, RequestState::Approved | RequestState::Processing) {
                self.drop_job(w, api, id, job).await;
                continue;
            }
            // The library was faster than the end of the import: that comes first.
            if job.moving.as_ref().is_some_and(Handover::published) {
                continue;
            }
            // The engine knows what it brought in, whatever the tags say.
            let read = job.stage == Stage::Imported
                && !job.imported.is_empty()
                && w.avail
                    .link_imported(&job.imported, r.kind, &r.mbid, self.now())?;
            let upgraded = job.upgrade.is_empty()
                || (job.stage == Stage::Imported && self.has_lossless(w, &r.mbid));
            if read || upgraded && self.in_library(w, &r).await? {
                let was = r.state;
                self.step(&mut r, &RequestEvent::Library(Have::All))?;
                r.error = None;
                if self.c.repo.update_if_state(&r, was)? {
                    self.emit(r.id);
                    done += 1;
                }
                self.drop_replaced(w, id);
                self.drop_job(w, api, id, job).await;
            } else if job.stage == Stage::Imported
                && self.now() - job.imported_at > UNMATCHED_NOTE_MS
            {
                self.s_note(
                    r.id,
                    "The files are in the library folder, but the library has not read all of them yet",
                )?;
            }
        }
        Ok(done)
    }

    /// Forgets a job; a download that runs for it is stopped, now or once slskd answers again.
    async fn drop_job(&self, w: &SlskdWiring, api: Option<&dyn SlskdApi>, id: &str, job: &Job) {
        let _ = self.edit(w, |s| {
            s.jobs.remove(id);
            Self::to_stop(s, id, job);
        });
        if let Some(api) = api {
            let _ = self.run_stops(w, api).await;
        }
    }

    /// Notes a grab that has to be stopped. Nothing to do for a job that is not downloading.
    fn to_stop(s: &mut State, id: &str, job: &Job) {
        if let Some(m) = &job.moving {
            m.undo();
        }
        if job.stage == Stage::Downloading && job.user.is_some() {
            let mut job = job.clone();
            job.stop = Some(Stop {
                request: id.to_owned(),
                ended: false,
                twins: false,
            });
            s.stops.insert(super::new_id().to_string(), job);
        }
    }

    /// Stops every grab nobody wants any more. What slskd did not take stays noted.
    async fn run_stops(&self, w: &SlskdWiring, api: &dyn SlskdApi) -> Result<()> {
        for (key, mut job) in self.state()?.stops {
            let done = self.stop_grab(api, &mut job).await;
            self.edit(w, |s| {
                if done {
                    s.stops.remove(&key);
                } else if let Some(j) = s.stops.get_mut(&key) {
                    *j = job;
                }
            })?;
        }
        Ok(())
    }

    /// Cancels the transfers of one grab that have not finished, by the ids slskd gave this
    /// order, and deletes their half files. Finished transfers, whole files and everything that
    /// is not from this order stay as they are. `false`: slskd has not done all of it yet.
    async fn stop_grab(&self, api: &dyn SlskdApi, job: &mut Job) -> bool {
        let Some(user) = job.user.clone() else {
            return true;
        };
        let Ok(list) = api.downloads(&user).await else {
            return false;
        };
        let mut done = true;
        if job.unconfirmed {
            let twins = job.stop.as_ref().is_some_and(|x| x.twins);
            if !twins {
                let (ids, unclear) = match_order(&list, job);
                for (f, id) in job.files.iter_mut().zip(ids) {
                    f.id = id;
                }
                if unclear {
                    tracing::warn!(
                        "music requests: slskd lists a withdrawn order more than once; those transfers are left alone"
                    );
                    if let Some(x) = &mut job.stop {
                        x.twins = true;
                    }
                }
            }
            // One of the twins is ours, and the album would load twice beside it.
            let j: &Job = job;
            let twin_runs = list.iter().any(|t| {
                runs(&t.status) && j.files.iter().any(|f| f.id.is_none() && fits(t, f, j))
            });
            // The order may still be on its way to slskd's list.
            done = job.files.iter().all(|f| f.id.is_some())
                || !twin_runs && self.now() - job.progress_at > ORDER_GRACE_MS;
        }
        let open: Vec<String> = list
            .iter()
            .filter(|t| t.status != TransferStatus::Succeeded)
            .filter(|t| job.files.iter().any(|f| f.id.as_ref() == Some(&t.id)))
            .map(|t| t.id.clone())
            .collect();
        let arrived = done;
        let ended = |list: &[Transfer]| {
            arrived && !list.iter().any(|t| open.contains(&t.id) && runs(&t.status))
        };
        if let Some(x) = &mut job.stop {
            x.ended = ended(&list);
        }
        if open.is_empty() {
            return done;
        }
        for t in &open {
            done &= api.cancel(&user, t).await.is_ok();
        }
        // slskd removes only transfers that already ended, and a cancel ends a running one a
        // moment later: the first call's remove may find nothing to remove. Look once more and
        // remove what is still listed.
        tokio::time::sleep(CANCEL_SETTLE).await;
        let Ok(left) = api.downloads(&user).await else {
            return false;
        };
        if let Some(x) = &mut job.stop {
            x.ended = ended(&left);
        }
        let mut whole = Vec::new();
        for t in left.iter().filter(|t| open.contains(&t.id)) {
            if t.status == TransferStatus::Succeeded {
                whole.push(t.id.clone()); // it finished in the last moment
                continue;
            }
            done &= api.cancel(&user, &t.id).await.is_ok()
                && matches!(t.status, TransferStatus::Failed(_));
        }
        if let Ok(Some(cfg)) = self.slskd_stored() {
            let halves: Vec<JobFile> = job
                .files
                .iter()
                .filter(|f| {
                    f.id.as_ref()
                        .is_some_and(|i| open.contains(i) && !whole.contains(i))
                })
                .cloned()
                .collect();
            let (dir, job) = (PathBuf::from(cfg.downloads_dir), job.clone());
            let _ = tokio::task::spawn_blocking(move || remove_halves(&dir, &halves, &job)).await;
        }
        done
    }

    /// Withdraws or deletes a request: its download is stopped in slskd (and, for an artist, the
    /// albums that are still on their way), its job is forgotten. The request row stays for
    /// the caller to delete.
    pub(super) async fn slskd_stop(&self, request: &MusicRequest) {
        let Some(w) = self.slskd.clone() else {
            return;
        };
        let key = request.id.to_string();
        let take = |s: &mut State, key: &str| {
            if let Some(job) = s.jobs.remove(key) {
                Self::to_stop(s, key, &job);
            }
        };
        let Ok(disco) = self.edit(&w, |s| {
            take(s, &key);
            s.discos.remove(&key)
        }) else {
            return;
        };
        let live = self.slskd_live(&w);
        let api = live
            .as_ref()
            .and_then(|(s, k)| w.connector.connect(&s.url, k).ok());
        for c in disco.into_iter().flat_map(|d| d.children) {
            let Some(kid) = c.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok()) else {
                continue;
            };
            // Only what this person's artist request made and nothing has finished yet.
            if kid.user_id != request.user_id || kid.state == RequestState::Available {
                continue;
            }
            let _ = self.edit(&w, |s| take(s, &c));
            let _ = self.c.repo.delete(kid.id);
        }
        // Without an answer from slskd the next rounds go on with it.
        if let Some(api) = api {
            let _ = self.run_stops(&w, api.as_ref()).await;
        }
    }

    /// The job goes back to wanted with a longer pause; `ban` keeps its user away for a while.
    async fn fail_job(
        &self,
        w: &SlskdWiring,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
        why: Why<'_>,
    ) -> Result<()> {
        let Why {
            code: reason,
            note,
            ban,
        } = why;
        self.edit(w, |s| Self::to_stop(s, id, job))?;
        self.run_stops(w, api).await?;
        let now = self.now();
        if ban && let Some(u) = &job.user {
            self.ban(w, u, BAN_MS)?;
        }
        let mut j = job.waiting();
        j.attempts = j.attempts.saturating_add(1);
        j.next_at = now + wanted_delay(j.attempts);
        j.reason = reason.to_owned();
        j.note = cut(note);
        self.put_job(w, id, j.clone())?;
        if let Ok(rid) = id.parse() {
            self.s_note(rid, &format!("{} (try {})", j.note, j.attempts))?;
        }
        Ok(())
    }

    /// Wanted again without counting a try (slskd busy, MusicBrainz away).
    fn postpone(&self, w: &SlskdWiring, id: &str, job: &Job, ms: i64, why: &str) -> Result<()> {
        let mut j = job.clone();
        j.next_at = self.now() + ms;
        j.reason = why.to_owned();
        self.put_job(w, id, j).map(|_| ())
    }

    async fn search_job(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
        st: &State,
    ) -> Result<bool> {
        let Ok(rid) = id.parse::<Id>() else {
            return Ok(false);
        };
        let r = self.c.repo.get(rid)?;
        let track = r.kind == MusicRequestKind::Track;
        // What to look for: the Soulseek text, the folder name, and how to rank the answers.
        enum Want {
            Album(Target, String),
            Track(TrackTarget, String),
        }
        let want = if track {
            match w.albums.track_facts(&r.mbid).await {
                Ok(Some(f)) => {
                    let artist = r.artist.clone().or(f.artist.clone());
                    let folder = safe_name(&format!(
                        "{} - {}",
                        artist.as_deref().unwrap_or("Unknown"),
                        f.album.as_deref().unwrap_or(&f.title)
                    ));
                    Want::Track(
                        TrackTarget {
                            title: f.title,
                            artist,
                            length_ms: f.length_ms,
                        },
                        folder,
                    )
                }
                Ok(None) => {
                    self.fail_job(
                        w,
                        api,
                        id,
                        job,
                        Why::new("no_tracklist", "MusicBrainz does not know this recording"),
                    )
                    .await?;
                    return Ok(false);
                }
                Err(_) => {
                    self.postpone(w, id, job, 5 * 60_000, "musicbrainz_down")?;
                    return Ok(false);
                }
            }
        } else {
            let info = match w.albums.tracks(&r.mbid).await {
                Ok(Some(i)) if i.track_count > 0 => i,
                Ok(_) => {
                    self.fail_job(
                        w,
                        api,
                        id,
                        job,
                        Why::new(
                            "no_tracklist",
                            "MusicBrainz has no track list for this album",
                        ),
                    )
                    .await?;
                    return Ok(false);
                }
                Err(_) => {
                    self.postpone(w, id, job, 5 * 60_000, "musicbrainz_down")?;
                    return Ok(false);
                }
            };
            let target = Target {
                title: r.title.clone(),
                artist: r.artist.clone().or(info.artist.clone()),
                track_count: info.track_count,
                total_ms: info.total_ms,
            };
            let folder = safe_name(&format!(
                "{} - {}{}",
                target.artist.as_deref().unwrap_or("Unknown"),
                target.title,
                info.year.map_or(String::new(), |y| format!(" ({y})"))
            ));
            Want::Album(target, folder)
        };
        let text = match &want {
            Want::Album(t, _) => search_text(t.artist.as_deref(), &t.title),
            Want::Track(t, _) => search_text(t.artist.as_deref(), &t.title),
        };
        let responses = match api.search(&text).await {
            Ok(x) => {
                Self::s_ok(w);
                x
            }
            Err(ArrError::Http(429, _)) => {
                self.postpone(w, id, job, BUSY_MS, "slskd_busy")?;
                return Ok(false);
            }
            Err(ArrError::Network(_) | ArrError::Http(..)) => {
                Self::s_fail(w, self.now());
                // Without this the same (oldest) job is picked again and again and every wish
                // behind it waits.
                self.postpone(w, id, job, SEARCH_RETRY_MS, "slskd_unreachable")?;
                return Ok(false);
            }
            Err(e) => {
                self.postpone(w, id, job, 5 * 60_000, "slskd_refused")?;
                self.s_note(rid, &format!("slskd: {}", user_text(&e)))?;
                return Ok(false);
            }
        };
        let rules = Rules {
            formats: if job.upgrade.is_empty() {
                cfg.formats.clone()
            } else {
                vec!["flac".to_owned()]
            },
            min_speed: u64::from(cfg.min_speed_kib) * 1024,
        };
        let now = self.now();
        let banned = |u: &str| {
            let until = st.bad_users.get(u);
            until.is_some_and(|t| still_waits(*t, now, BAN_MS))
        };
        let (out, (code, why), dest_name) = match &want {
            Want::Album(t, folder) => {
                let out = rank(&responses, t, &rules, &banned);
                let why = why_not(&out);
                (out, why, folder.clone())
            }
            Want::Track(t, folder) => {
                let out = rank_track(&responses, t, &rules, &banned);
                let why = why_not_track(&out);
                (out, why, folder.clone())
            }
        };
        // Somebody who is only skipped for now has it all the same.
        let found = !out.picks.is_empty()
            || !match &want {
                Want::Album(t, _) => rank(&responses, t, &rules, &|_| false),
                Want::Track(t, _) => rank_track(&responses, t, &rules, &|_| false),
            }
            .picks
            .is_empty();
        self.note_look(rid, super::looks::SLSKD, found)?;
        let mut tried = 0;
        let mut taken = None;
        for pick in out.picks.iter().take(GRAB_TRIES) {
            tried += 1;
            let known = match api.downloads(&pick.username).await {
                Ok(l) => l,
                Err(ArrError::Http(429, _)) => {
                    self.postpone(w, id, job, BUSY_MS, "slskd_busy")?;
                    return Ok(false);
                }
                Err(_) => {
                    Self::s_fail(w, self.now());
                    self.postpone(w, id, job, SEARCH_RETRY_MS, "slskd_unreachable")?;
                    return Ok(false);
                }
            };
            // Somebody already loads these files from this user: slskd takes no second order for
            // them, and that download is none of ours. The next folder.
            if known
                .iter()
                .any(|t| runs(&t.status) && pick.files.iter().any(|(n, _)| *n == t.filename))
            {
                taken = Some(pick.username.clone());
                continue;
            }
            let (dir, names) = (PathBuf::from(&cfg.downloads_dir), pick.files.clone());
            let there = tokio::task::spawn_blocking(move || lying_there(&dir, &names))
                .await
                .unwrap_or_default();
            let mut j = job.clone();
            j.stage = Stage::Downloading;
            j.user = Some(pick.username.clone());
            j.quality = Some(pick.quality.name().to_owned());
            j.dest_name = dest_name.clone();
            j.files = pick
                .files
                .iter()
                .map(|(n, size)| JobFile {
                    name: n.clone(),
                    size: *size,
                    id: None,
                })
                .collect();
            j.unconfirmed = true;
            j.known = known.into_iter().map(|t| t.id).collect();
            j.there = there;
            j.bytes = 0;
            j.progress_at = self.now();
            j.reason = "ordering".into();
            j.note = format!("Ordering {} files from {}", pick.files.len(), pick.username);
            // Removed or switched off while the search ran: nobody could end the order later.
            if self.slskd_live(w).is_none() {
                return Ok(false);
            }
            // Written down before it is sent: whatever happens to the answer or to the engine,
            // the next round knows about it.
            if !self.put_job(w, id, j.clone())? {
                return Ok(false); // withdrawn while the search ran
            }
            let ban_ms = match api.enqueue(&pick.username, &pick.files).await {
                Ok(e) => {
                    Self::s_ok(w);
                    for f in &mut j.files {
                        f.id = e
                            .enqueued
                            .iter()
                            .find(|t| t.filename == f.name)
                            .map(|t| t.id.clone());
                    }
                    if e.failed == 0 && j.files.iter().all(|f| f.id.is_some()) {
                        self.confirm(w, api, id, rid, j).await?;
                        return Ok(true);
                    }
                    BAN_MS
                }
                Err(ArrError::Http(429, _)) => {
                    self.postpone(w, id, job, BUSY_MS, "slskd_busy")?;
                    return Ok(false);
                }
                // No answer, or none that can be read: the order may have arrived.
                Err(ArrError::Network(_) | ArrError::Parse) => {
                    Self::s_fail(w, self.now());
                    return Ok(false);
                }
                // slskd is done with the order and calls it a failure. Its list says what is
                // left of it.
                Err(e) => {
                    let Ok(list) = api.downloads(&pick.username).await else {
                        Self::s_fail(w, self.now());
                        return Ok(false);
                    };
                    let (ids, unclear) = match_order(&list, &j);
                    if unclear {
                        return Ok(false); // the next round tells the admin
                    }
                    for (f, i) in j.files.iter_mut().zip(ids) {
                        f.id = i;
                    }
                    if j.files.iter().all(|f| f.id.is_some()) {
                        self.confirm(w, api, id, rid, j).await?;
                        return Ok(true);
                    }
                    match e {
                        ArrError::Http(c, m)
                            if c >= 500 && !m.to_lowercase().contains("offline") =>
                        {
                            REFUSED_MS
                        }
                        _ => BAN_MS,
                    }
                }
            };
            // Taken in part or not at all: undo our part, and try the next folder.
            j.unconfirmed = false;
            if !self.edit(w, |s| {
                Self::to_stop(s, id, &j);
                match s.jobs.get_mut(id) {
                    Some(x) if x.created_at == job.created_at => {
                        *x = job.clone();
                        true
                    }
                    _ => false,
                }
            })? {
                self.run_stops(w, api).await?;
                return Ok(false);
            }
            self.run_stops(w, api).await?;
            self.ban(w, &pick.username, ban_ms)?;
            if self.state()?.held(id, &job.mbid) {
                return Ok(false); // searched again once slskd has undone it
            }
        }
        let why = match (tried, &taken) {
            (0, _) => Why::new(code, &why),
            (_, Some(_)) => Why::new(
                "grab_failed",
                "slskd already downloads the best folder for somebody else",
            ),
            _ => Why::new(
                "grab_failed",
                "The best folders could not be queued (the users are offline or refused)",
            ),
        };
        self.fail_job(w, api, id, job, why).await?;
        Ok(false)
    }

    /// slskd took the whole order: the job knows its transfers now. Withdrawn meanwhile: they
    /// are cancelled again.
    async fn confirm(
        &self,
        w: &SlskdWiring,
        api: &dyn SlskdApi,
        id: &str,
        rid: Id,
        mut j: Job,
    ) -> Result<()> {
        j.unconfirmed = false;
        j.progress_at = self.now();
        j.reason = "downloading".into();
        j.note = format!(
            "Downloading {} files ({}) from {}",
            j.files.len(),
            j.quality.as_deref().unwrap_or_default(),
            j.user.as_deref().unwrap_or_default()
        );
        let note = j.note.clone();
        if self.put_job(w, id, j.clone())? {
            return self.s_note(rid, &note);
        }
        self.edit(w, |s| Self::to_stop(s, id, &j))?;
        self.run_stops(w, api).await
    }

    fn ban(&self, w: &SlskdWiring, user: &str, ms: i64) -> Result<()> {
        let until = self.now() + ms;
        let u = user.to_owned();
        self.edit(w, |s| s.bad_users.insert(u, until)).map(|_| ())
    }

    async fn poll_job(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
    ) -> Result<Poll> {
        if job.moving.is_some() {
            // Whatever slskd lists by now.
            return Ok(if self.move_job(w, cfg, api, id, job).await? {
                Poll::Imported
            } else {
                Poll::Go
            });
        }
        let Some(user) = job.user.clone() else {
            self.fail_job(
                w,
                api,
                id,
                job,
                Why::new("grab_failed", "The job lost its user"),
            )
            .await?;
            return Ok(Poll::Go);
        };
        let list = match api.downloads(&user).await {
            Ok(l) => {
                Self::s_ok(w);
                l
            }
            Err(ArrError::Http(429, _)) => return Ok(Poll::Stop),
            Err(_) => {
                Self::s_fail(w, self.now());
                return Ok(Poll::Stop);
            }
        };
        let found;
        let job = if job.unconfirmed {
            let (ids, unclear) = match_order(&list, job);
            if unclear {
                if let Ok(rid) = id.parse() {
                    self.s_note(
                        rid,
                        &format!(
                            "The answer to the order got lost and slskd lists the files of {user} more than once: nothing is touched or ordered again. Please check slskd, then cancel or retry here"
                        ),
                    )?;
                }
                return Ok(Poll::Go);
            }
            let mut j = job.clone();
            let all = ids.iter().all(Option::is_some);
            let any = ids.iter().any(Option::is_some);
            for (f, i) in j.files.iter_mut().zip(ids) {
                f.id = i;
            }
            let now = self.now();
            if !all {
                if now - j.progress_at <= ORDER_GRACE_MS {
                    return Ok(Poll::Go); // it may still be on its way
                }
                if any {
                    j.unconfirmed = false;
                    let why = format!("{user} took only a part of the order");
                    self.fail_job(w, api, id, &j, Why::ban("grab_failed", &why))
                        .await?;
                } else {
                    // It never arrived: nothing to undo, and nobody's fault.
                    let mut j = job.waiting();
                    j.attempts = j.attempts.saturating_add(1);
                    j.next_at = now;
                    j.reason = "order_lost".into();
                    j.note = "The order did not reach slskd; the album is searched again".into();
                    self.put_job(w, id, j)?;
                }
                return Ok(Poll::Go);
            }
            j.unconfirmed = false;
            j.progress_at = now;
            j.reason = "downloading".into();
            self.put_job(w, id, j.clone())?;
            found = j;
            &found
        } else {
            job
        };
        let mut seen: Vec<&Transfer> = Vec::new();
        let mut missing = false;
        for f in &job.files {
            match list.iter().find(|t| {
                f.id.as_deref() == Some(t.id.as_str()) || (f.id.is_none() && t.filename == f.name)
            }) {
                Some(t) => seen.push(t),
                None => missing = true,
            }
        }
        if let Some(t) = seen
            .iter()
            .find(|t| matches!(t.status, TransferStatus::Failed(_)))
        {
            let why = match &t.status {
                TransferStatus::Failed(w) => w.clone(),
                _ => String::new(),
            };
            self.fail_job(
                w,
                api,
                id,
                job,
                Why::ban(
                    "download_failed",
                    &format!("{user} did not finish the download ({why})"),
                ),
            )
            .await?;
            return Ok(Poll::Go);
        }
        if missing {
            self.fail_job(
                w,
                api,
                id,
                job,
                Why::ban(
                    "download_failed",
                    &format!("slskd lost the transfers of {user}"),
                ),
            )
            .await?;
            return Ok(Poll::Go);
        }
        let done = seen
            .iter()
            .filter(|t| t.status == TransferStatus::Succeeded)
            .count();
        if done == job.files.len() {
            return Ok(if self.import_job(w, cfg, api, id, job).await? {
                Poll::Imported
            } else {
                Poll::Go
            });
        }
        let bytes: u64 = seen.iter().map(|t| t.bytes).sum();
        let sending = seen.iter().any(|t| t.status == TransferStatus::InProgress);
        let mut j = job.clone();
        j.look(bytes, sending, self.now());
        let over = if sending {
            (j.stalled_ms > STALL_MS).then(|| format!("{user} stopped sending"))
        } else {
            (j.quiet_ms > QUEUE_MS).then(|| format!("{user} did not send anything for hours"))
        };
        if let Some(why) = over {
            self.fail_job(w, api, id, job, Why::ban("stalled", &why))
                .await?;
            return Ok(Poll::Go);
        }
        let note = format!(
            "Downloading from {user}: {done} of {} files",
            job.files.len()
        );
        j.note = note.clone();
        self.put_job(w, id, j)?;
        if let Ok(rid) = id.parse() {
            self.s_note(rid, &note)?;
        }
        Ok(Poll::Go)
    }

    /// The first music library root: where finished albums are collected.
    pub(super) fn music_root(&self) -> Result<PathBuf> {
        self.c
            .libraries
            .list()?
            .into_iter()
            .find(|l| l.kind == LibraryKind::Music && l.music_enabled)
            .and_then(|l| l.roots.first().cloned())
            .ok_or(EngineError::NotFound)
    }

    /// Checks the finished files and takes them over.
    async fn import_job(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
    ) -> Result<bool> {
        let req = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok());
        let track = req
            .as_ref()
            .is_some_and(|r| r.kind == MusicRequestKind::Track);
        // What the files must be: an album (count, length, tags) or one recording.
        let expect = match (&w.verify, req) {
            (Some(_), Some(r)) if track => {
                w.albums.track_facts(&r.mbid).await.ok().flatten().map(|f| {
                    (
                        String::new(),
                        AlbumTracks {
                            // No album title: the tag of a single track may name any release.
                            title: String::new(),
                            artist: f.artist,
                            year: f.year,
                            track_count: 1,
                            total_ms: f.length_ms,
                        },
                        Some(f.title),
                    )
                })
            }
            (Some(_), Some(r)) => w
                .albums
                .tracks(&r.mbid)
                .await
                .ok()
                .flatten()
                .map(|a| (r.mbid, a, None)),
            _ => None,
        };
        // Walking the downloads folder and probing the headers of a whole album block for
        // seconds; that never parks a runtime worker.
        let me = self.clone();
        let cfg_b = cfg.clone();
        let job_b = job.clone();
        let verify = w.verify.clone();
        let plan = tokio::task::spawn_blocking(move || -> std::result::Result<Handover, Fail> {
            let (cfg, job) = (&cfg_b, &job_b);
            let root = me
                .music_root()
                .map_err(|_| "No music library with music switched on".to_owned())?;
            let found = locate(Path::new(&cfg.downloads_dir), &job.files).ok_or_else(|| {
                "The files are not in slskd's downloads folder as the engine sees it".to_owned()
            })?;
            if let Some(probe) = &verify {
                let paths: Vec<PathBuf> = found.iter().map(|(p, _)| p.clone()).collect();
                let (mbid, album, title) = match &expect {
                    Some((m, a, t)) => (m.as_str(), Some(a), t.as_deref()),
                    None => ("", None, None),
                };
                if let Err(b) = verify::check(
                    probe.as_ref(),
                    &paths,
                    job.quality.as_deref(),
                    album,
                    mbid,
                    title,
                ) {
                    return Err(Fail::Bad(b, found));
                }
            }
            // Cover pictures lying next to the tracks come along; next to a file that is not ours
            // they are not ours either. A single track brings none: it could replace the album's
            // own.
            let ours = !found.iter().any(|(f, _)| job.was_there(f));
            let src = found
                .first()
                .filter(|_| !track)
                .and_then(|(f, rel)| f.ancestors().nth(rel.components().count().min(2)));
            let pictures = src
                .map(std::fs::read_dir)
                .into_iter()
                .flatten()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let ext = p.extension().and_then(|x| x.to_str());
                    matches!(
                        ext.map(str::to_ascii_lowercase).as_deref(),
                        Some("jpg" | "jpeg" | "png")
                    ) && std::fs::symlink_metadata(p)
                        .is_ok_and(|m| m.is_file() && m.len() < 20 * 1024 * 1024)
                })
                .map(|p| (p, ours))
                .collect();
            let files = found.into_iter().map(|(p, rel)| {
                let ours = !job.was_there(&p);
                (p, rel, ours)
            });
            let load = Load {
                name: if job.dest_name.is_empty() {
                    "Album"
                } else {
                    &job.dest_name
                },
                // Tracks of one album share its folder; an album never lands in a folder of another.
                single: track,
                files: files.collect(),
                pictures,
                top: &cfg.downloads_dir,
                own_dir: None,
            };
            Ok(Handover::new(&root.join(STAGING), load)?)
        })
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        match plan {
            Ok(plan) => {
                let mut j = job.clone();
                j.moving = Some(plan);
                j.next_at = 0;
                // Saved before the first file: after a stop the next round goes on with it.
                if !self.put_job(w, id, j.clone())? {
                    return Ok(false);
                }
                self.move_job(w, cfg, api, id, &j).await
            }
            Err(Fail::Msg(msg)) => {
                self.fail_job(w, api, id, job, Why::new("import_failed", &msg))
                    .await?;
                Ok(false)
            }
            Err(Fail::Bad(b, found)) => {
                self.quarantine_job(w, cfg, api, id, job, b, found).await?;
                Ok(false)
            }
        }
    }

    /// Is the request still open and this its order?
    fn s_wanted(&self, id: &str, job: &Job) -> bool {
        let open = id
            .parse::<Id>()
            .ok()
            .and_then(|i| self.c.repo.get(i).ok())
            .is_some_and(|r| matches!(r.state, RequestState::Approved | RequestState::Processing));
        open && self.state().is_ok_and(|s| {
            s.jobs
                .get(id)
                .is_some_and(|j| j.moving.is_some() && j.created_at == job.created_at)
        })
    }

    /// Takes the files into `<root>/Swiftly Import/<name>` (or goes on with it), then clears
    /// slskd's list, puts a replaced lossy copy away and starts the scan.
    async fn move_job(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
    ) -> Result<bool> {
        let ready = wait_over(job.next_at, self.now());
        let Some(mut plan) = job.moving.clone().filter(|_| ready) else {
            return Ok(false);
        };
        let (me, w_b, id_b, job_b) = (self.clone(), w.clone(), id.to_owned(), job.clone());
        // Copying a whole album across file systems takes minutes.
        let (end, mut plan) = tokio::task::spawn_blocking(move || {
            if me.s_wanted(&id_b, &job_b) && !plan.published() && !w_b.ingest.ready(plan.base()) {
                return (End::Later(AWAY.into()), plan);
            }
            let end = plan.run(
                || me.s_wanted(&id_b, &job_b),
                |p| {
                    let mut j = job_b.clone();
                    j.moving = Some(p.clone());
                    me.put_job(&w_b, &id_b, j).unwrap_or(false)
                },
            );
            (end, plan)
        })
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        let mut j = job.clone();
        let (done, note) = match end {
            End::Done(dest) => {
                if let Some(user) = &job.user {
                    for t in job.files.iter().filter_map(|f| f.id.as_ref()) {
                        let _ = api.cancel(user, t).await;
                    }
                }
                self.quarantine_replaced(w, cfg, id, job)?;
                w.ingest.scan(dest);
                j.stage = Stage::Imported;
                j.imported = plan.tracks();
                j.moving = None;
                j.imported_at = self.now();
                j.reason = "imported".into();
                (
                    true,
                    "In the library folder, waiting for the scan".to_owned(),
                )
            }
            End::Later(why) => {
                j.next_at = self.now() + plan.pause();
                j.moving = Some(plan);
                j.reason = "import_waits".into();
                (false, format!("{why}. It goes on later"))
            }
            End::Gone => return Ok(false),
            End::Broken(why) => {
                self.fail_job(w, api, id, job, Why::ban("import_failed", &why))
                    .await?;
                return Ok(false);
            }
        };
        j.note.clone_from(&note);
        if self.put_job(w, id, j)?
            && let Ok(rid) = id.parse()
        {
            self.s_note(rid, &note)?;
        }
        Ok(done)
    }

    /// Moves the files that failed the check into the quarantine folder and sends the job back
    /// to wanted without the user.
    #[allow(clippy::too_many_arguments)]
    async fn quarantine_job(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        api: &dyn SlskdApi,
        id: &str,
        job: &Job,
        bad: verify::Bad,
        found: Vec<(PathBuf, PathBuf)>,
    ) -> Result<()> {
        let base = Path::new(&cfg.downloads_dir).join(QUARANTINE);
        let name = self.quarantine_name(&base, &job.dest_name)?;
        let mut moved = 0u32;
        for (from, rel) in &found {
            let plain = rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
            let to = base.join(&name).join(rel);
            if plain && take_file(from, &to, !job.was_there(from)).is_ok() {
                moved += 1;
            }
        }
        let q = Quarantined {
            request_id: id.to_owned(),
            reason: bad.code.to_owned(),
            note: cut(&bad.note),
            user: job.user.clone(),
            files: moved,
            at: self.now(),
        };
        let key = name;
        self.edit(w, |s| s.quarantine.insert(key, q))?;
        let note = format!("Quarantined: {}", bad.note);
        self.fail_job(w, api, id, job, Why::ban("quarantined", &note))
            .await
    }

    /// A free folder name inside the quarantine for `stem`.
    fn quarantine_name(&self, base: &Path, stem: &str) -> Result<String> {
        let stem = if stem.is_empty() { "Album" } else { stem };
        let mut name = stem.to_owned();
        let mut n = 1;
        while base.join(&name).exists() || self.state()?.quarantine.contains_key(&name) {
            n += 1;
            name = format!("{stem} ({n})");
        }
        Ok(name)
    }

    /// An upgrade: the new lossless files are in the import folder, so the old lossy files move
    /// into the quarantine until the library holds the new ones. Only files inside the music
    /// root move; a file that is gone or refuses to move stays where it is.
    fn quarantine_replaced(
        &self,
        w: &SlskdWiring,
        cfg: &Stored,
        id: &str,
        job: &Job,
    ) -> Result<()> {
        if job.upgrade.is_empty() {
            return Ok(());
        }
        let root = self.music_root()?;
        let base = Path::new(&cfg.downloads_dir).join(QUARANTINE);
        let stem = format!("{} (MP3)", job.dest_name);
        // After a stop in the middle the rest follows into the same folder.
        let begun = self.state()?.quarantine.into_iter();
        let mut begun = begun.filter(|(_, q)| q.request_id == id && q.reason == REPLACED);
        let (name, mut q) = match begun.next() {
            Some(x) => x,
            None => (
                self.quarantine_name(&base, &stem)?,
                Quarantined {
                    request_id: id.to_owned(),
                    reason: REPLACED.to_owned(),
                    note: "ersetzt durch FLAC".to_owned(),
                    user: None,
                    files: 0,
                    at: self.now(),
                },
            ),
        };
        let key = name.clone();
        let entry = q.clone();
        self.edit(w, |s| s.quarantine.insert(key, entry))?;
        for old in &job.upgrade {
            let old = Path::new(old);
            let inside = old.starts_with(&root)
                && !old
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir));
            let (true, Some(file)) = (inside && old.is_file(), old.file_name()) else {
                continue;
            };
            let mut to = base.join(&name).join(file);
            let mut n = 1;
            while to.exists() {
                n += 1;
                to = base
                    .join(&name)
                    .join(format!("{n} - {}", file.to_string_lossy()));
            }
            let _ = move_file(old, &to);
        }
        q.files = u32::try_from(walk(&base.join(&name)).len()).unwrap_or(u32::MAX);
        if q.files == 0 {
            self.edit(w, |s| s.quarantine.remove(&name))?;
            return Ok(());
        }
        self.edit(w, |s| s.quarantine.insert(name, q))?;
        Ok(())
    }

    /// The new files are in the library: the old ones kept for this request can go.
    fn drop_replaced(&self, w: &SlskdWiring, id: &str) {
        let Some((cfg, _)) = self.slskd_live(w) else {
            return;
        };
        let Ok(st) = self.state() else {
            return;
        };
        for (name, q) in &st.quarantine {
            if q.request_id == id && q.reason == REPLACED && safe_name(name) == *name {
                let n = name.clone();
                if self.edit(w, |s| s.quarantine.remove(&n)).is_ok() {
                    let _ = std::fs::remove_dir_all(
                        Path::new(&cfg.downloads_dir).join(QUARANTINE).join(name),
                    );
                }
            }
        }
    }

    // ---- the wanted list ----

    /// Admin only: every album slskd works on, with why it waits.
    pub fn wanted_list(&self, a: &Actor) -> Result<Vec<WantedView>> {
        self.slskd_admin(a)?;
        let st = self.state()?;
        let mut out = Vec::new();
        for (id, j) in st.jobs {
            let Some(r) = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok()) else {
                continue;
            };
            out.push(WantedView {
                request_id: id,
                title: r.title,
                artist: r.artist,
                stage: j.stage.name(),
                attempts: j.attempts,
                next_attempt_at: (j.stage == Stage::Wanted).then_some(j.next_at),
                reason: j.reason,
                note: j.note,
                user: j.user,
            });
        }
        out.sort_by_key(|v| (v.stage != "wanted", v.next_attempt_at));
        Ok(out)
    }

    /// Admin only: search again now. A request that was cancelled (failed) is approved again.
    pub fn wanted_retry(&self, a: &Actor, id: Id) -> Result<()> {
        let w = self.slskd_admin(a)?.clone();
        let key = id.to_string();
        let now = self.now();
        let had = self.edit(&w, |s| match s.jobs.get_mut(&key) {
            Some(j) if j.stage == Stage::Wanted => {
                j.next_at = now;
                true
            }
            Some(_) => true,
            None => false,
        })?;
        if had {
            return Ok(());
        }
        let mut r = self.c.repo.get(id)?;
        if r.state != RequestState::Failed {
            return Err(EngineError::NotFound);
        }
        let was = r.state;
        self.step(&mut r, &RequestEvent::Retry)?;
        r.error = None;
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(id);
        }
        Ok(())
    }

    /// Admin only: the folders that failed the check, newest first.
    pub fn quarantine_list(&self, a: &Actor) -> Result<Vec<QuarantineView>> {
        self.slskd_admin(a)?;
        let mut out: Vec<QuarantineView> = Vec::new();
        for (id, q) in self.state()?.quarantine {
            let r = q
                .request_id
                .parse::<Id>()
                .ok()
                .and_then(|i| self.c.repo.get(i).ok());
            out.push(QuarantineView {
                id,
                request_id: q.request_id,
                title: r.as_ref().map_or_else(String::new, |r| r.title.clone()),
                artist: r.and_then(|r| r.artist),
                reason: q.reason,
                note: q.note,
                user: q.user,
                files: q.files,
                at: q.at,
            });
        }
        out.sort_by_key(|v| std::cmp::Reverse(v.at));
        Ok(out)
    }

    /// Admin only: the folder is the album after all. It moves into the import folder, the scan
    /// starts, and the request waits for the library as after a normal import.
    pub fn quarantine_release(&self, a: &Actor, id: &str) -> Result<()> {
        let w = self.slskd_admin(a)?.clone();
        let (cfg, _) = self.slskd_live(&w).ok_or(EngineError::NotFound)?;
        let q = self
            .state()?
            .quarantine
            .get(id)
            .cloned()
            .ok_or(EngineError::NotFound)?;
        let src = Path::new(&cfg.downloads_dir).join(QUARANTINE).join(id);
        if safe_name(id) != id || !src.is_dir() {
            return Err(EngineError::NotFound);
        }
        let base = self.music_root()?.join(STAGING);
        if !w.ingest.ready(&base) {
            return Err(EngineError::Offline { path: base });
        }
        let mut dest = base.join(id);
        let mut n = 1;
        while dest.exists() {
            n += 1;
            dest = base.join(format!("{id} ({n})"));
        }
        for (from, _) in walk(&src) {
            let rel = from.strip_prefix(&src).map_err(|_| EngineError::NotFound)?;
            move_file(&from, &dest.join(rel)).map_err(|e| EngineError::Io(e.to_string()))?;
        }
        let _ = std::fs::remove_dir_all(&src);
        let tracks = tracks_below(&dest);
        w.ingest.scan(dest);
        let now = self.now();
        let key = id.to_owned();
        let rid = q.request_id.clone();
        self.edit(&w, |s| {
            s.quarantine.remove(&key);
            if let Some(j) = s.jobs.get_mut(&rid) {
                j.stage = Stage::Imported;
                j.imported = tracks;
                j.imported_at = now;
                j.reason = "imported".into();
                j.note = "Released from quarantine, waiting for the scan".into();
            }
        })?;
        Ok(())
    }

    /// Admin only: throws the quarantined files away.
    pub fn quarantine_delete(&self, a: &Actor, id: &str) -> Result<()> {
        let w = self.slskd_admin(a)?.clone();
        let (cfg, _) = self.slskd_live(&w).ok_or(EngineError::NotFound)?;
        if safe_name(id) != id {
            return Err(EngineError::NotFound);
        }
        let key = id.to_owned();
        self.edit(&w, |s| s.quarantine.remove(&key))?
            .ok_or(EngineError::NotFound)?;
        let _ = std::fs::remove_dir_all(Path::new(&cfg.downloads_dir).join(QUARANTINE).join(id));
        Ok(())
    }

    /// Admin only: stops looking. The request fails with a note; transfers are cancelled on the
    /// next run (or right away when slskd answers).
    pub async fn wanted_cancel(&self, a: &Actor, id: Id) -> Result<()> {
        let w = self.slskd_admin(a)?.clone();
        let key = id.to_string();
        self.edit(&w, |s| {
            let job = s.jobs.remove(&key)?;
            Self::to_stop(s, &key, &job);
            Some(())
        })?
        .ok_or(EngineError::NotFound)?;
        let api = self
            .slskd_live(&w)
            .and_then(|(cfg, k)| w.connector.connect(&cfg.url, &k).ok());
        if let Some(api) = api {
            self.run_stops(&w, api.as_ref()).await?;
        }
        let mut r = self.c.repo.get(id)?;
        let was = r.state;
        if matches!(was, RequestState::Approved | RequestState::Processing) {
            self.step(&mut r, &RequestEvent::SendFailed)?;
            r.error = Some("Cancelled by an admin".into());
            if self.c.repo.update_if_state(&r, was)? {
                self.emit(id);
            }
        }
        Ok(())
    }
}

/// Why a job goes back to wanted.
struct Why<'a> {
    code: &'a str,
    note: &'a str,
    /// Keep the user of the failed grab away for a while.
    ban: bool,
}

impl<'a> Why<'a> {
    fn new(code: &'a str, note: &'a str) -> Self {
        Why {
            code,
            note,
            ban: false,
        }
    }
    fn ban(code: &'a str, note: &'a str) -> Self {
        Why {
            code,
            note,
            ban: true,
        }
    }
}

enum Poll {
    Go,
    Imported,
    /// slskd is busy or away: nothing more this round.
    Stop,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_and_stop_at_a_day() {
        assert_eq!(wanted_delay(1), 30 * 60_000);
        assert_eq!(wanted_delay(2), 60 * 60_000);
        assert_eq!(wanted_delay(7), WANTED_MAX_MS);
        assert_eq!(wanted_delay(40), WANTED_MAX_MS);
    }

    /// The clock ran ten years ahead for a moment and is right again.
    #[test]
    fn a_wait_from_a_clock_that_ran_ahead_is_over() {
        let now = 1_800_000_000_000;
        let due = |next_at: i64| {
            let st: State = serde_json::from_value(serde_json::json!({
                "jobs": {"a": {"stage": "wanted", "attempts": 1, "next_at": next_at,
                               "reason": "", "note": "", "created_at": 1}},
                "bad_users": {},
            }))
            .unwrap();
            st.due(now, &HashSet::new()).is_some()
        };
        assert!(due(now));
        assert!(!due(now + 1));
        assert!(!due(now + WANTED_MAX_MS), "the longest real wait");
        assert!(due(now + 3650 * 86_400_000));
    }

    #[test]
    fn an_artist_without_studio_albums_gives_eps_and_only_then_live_albums() {
        let hit = |title: &str, primary: &str, secondary: &[&str], year: i32| MusicAlbumHit {
            mbid: title.into(),
            title: title.into(),
            artist: None,
            artist_mbid: None,
            primary_type: Some(primary.into()),
            secondary_types: secondary.iter().map(|s| (*s).to_owned()).collect(),
            year: Some(year),
            release_date: None,
            cover_url: String::new(),
        };
        let take = |l: &[MusicAlbumHit]| -> Vec<String> {
            let found = studio_albums(l);
            found.iter().map(|a| a.title.clone()).collect()
        };
        let mut all = vec![
            hit("single", "Single", &[], 2001),
            hit("live", "Album", &["Live"], 2002),
        ];
        assert_eq!(take(&all[..1]), Vec::<String>::new(), "never singles");
        assert_eq!(take(&all), ["live"]);
        all.push(hit("live ep", "EP", &["Live"], 2003));
        all.push(hit("ep", "EP", &[], 2004));
        assert_eq!(take(&all), ["ep"]);
        all.push(hit("second", "Album", &[], 2006));
        all.push(hit("first", "Album", &[], 2005));
        assert_eq!(take(&all), ["first", "second"]);
        let many: Vec<_> = (0..300)
            .map(|n| hit(&format!("a{n}"), "Album", &[], n))
            .collect();
        assert_eq!(take(&many).len(), 100, "not hundreds at once");
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(
            safe_name("AC/DC - Back: In Black"),
            "AC_DC - Back_ In Black"
        );
        assert_eq!(safe_name("..."), "Album");
        assert_eq!(safe_name("  "), "Album");
    }
}
