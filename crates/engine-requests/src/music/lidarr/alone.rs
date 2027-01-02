//! One song through Lidarr, which only knows whole albums. The smallest official edition with the song is made the only one
//! Lidarr may take. What comes beside the song stays out of the library until it is decided: it goes only when it is proven
//! that this very request brought it and nobody else has anything to do with it ([`Look::may_go`]); in doubt it stays, and the
//! request says with how many others the song came.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_domain::in_use::is_in_use;
use engine_domain::music_requests::{MusicAlbumInfo, MusicRequest, MusicRequestKind, SongPlace};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::super::MusicRequests;
use super::super::delete::beside;
use super::super::slskd::ImportTrigger;
use super::super::stuck::{AGAIN_FIRST_MS, AGAIN_MAX_MS, GAVE_UP, HANGS, NOTHING_FOUND, SEARCH_MS};
use super::{GONE_GRACE_MS, Job, LISTED_MS, LidarrWiring, NOTE_MAX, Stored, below};
use crate::arr::ArrError;
use crate::lidarr::{
    AddAlbum, AlbumFile, AlbumNow, LidarrApi, Queued, SongOn, SongPast, SongPin, TakeSong,
    find_song,
};
use crate::song::{SongFile, SongSlot, SongWanted, choose, is_title_song, place};

/// Where each asked song comes from, by request id.
const FROM_KEY: &str = "music_requests.song_from";
/// So many albums are tried for one song.
const TRIES: usize = 3;
const MB_SILENT: &str = "MusicBrainz antwortet gerade nicht. Es wird später noch mal versucht.";
/// A file nobody knows yet is kept out of the library at most this long.
const UNKNOWN_MS: i64 = 30 * 60_000;
/// Lidarr knows a file this long after it put it there.
const KNOWN_MS: i64 = 60_000;
/// Lidarr is through with a download this long after the song came out of it.
const IMPORT_MS: i64 = 10 * 60_000;
/// So often a delete that fails is tried.
const DROPS: u32 = 10;
/// A download that was not the song: the search goes on at once so often.
const AT_ONCE: u32 = 5;

/// What the songs need beside Lidarr; set with [`MusicRequests::with_songs`].
#[derive(Clone)]
pub(in crate::music) struct SongWiring {
    info: Arc<dyn MusicAlbumInfo>,
    ingest: Arc<dyn ImportTrigger>,
    /// What MusicBrainz said since the start, by recording.
    places: Arc<std::sync::Mutex<HashMap<String, Vec<SongPlace>>>>,
}

/// How Lidarr stood before only one edition was allowed.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(super) struct Was {
    url: String,
    release: i64,
}

/// A request for one song on its way through Lidarr.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub(super) struct One {
    /// The one edition Lidarr may take (MusicBrainz id). `None`: the album comes as a whole, for somebody else.
    pin: Option<String>,
    length_ms: u64,
    /// Sent (Unix ms).
    pub(super) since: i64,
    /// The last event of the album in Lidarr's own history at that time: its clock may be another one than ours.
    event: Option<i64>,
    /// What the album had before us or got from somebody else meanwhile: the numbers of the files, and the recordings in them.
    files: Vec<i64>,
    had: Vec<String>,
    /// Every download that came because of us.
    pub(super) loads: Vec<String>,
    /// The folder of the artist below the root folder, and the files of the album there that nobody has decided on.
    dir: PathBuf,
    hide: Vec<PathBuf>,
    /// The file with the song: the library may read it at once.
    show: Option<PathBuf>,
    /// The song has its file since then.
    came: Option<i64>,
    /// Nothing is on its way since then.
    idle: Option<i64>,
    drops: u32,
    /// Another song of the same download is in the library already and its request is over: what is left to clean up is for
    /// this one.
    heir: bool,
    /// What came beside the song is decided on: so many stayed.
    stay: Option<u32>,
}

/// What a request for a song says beside itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SongFrom {
    /// The release group the song comes from: its cover is the one of the request.
    pub release_group: String,
    pub release_title: String,
    #[serde(default)]
    pub primary_type: Option<String>,
    /// So many other songs come with it and stay; 0: the song alone.
    pub other_songs: u32,
}

/// What the library sees of one request on its way.
#[derive(Clone, Default)]
struct Out {
    dir: PathBuf,
    hide: Vec<PathBuf>,
    show: Option<PathBuf>,
}

impl Out {
    fn of(one: &One) -> Self {
        Out {
            dir: one.dir.clone(),
            hide: one.hide.clone(),
            show: one.show.clone(),
        }
    }
}

/// New files of the albums single songs come from, which the library does not get to see yet.
#[derive(Default)]
pub(in crate::music) struct Held {
    /// By request id; `None`: not read since the start.
    jobs: Option<HashMap<String, Out>>,
    /// Files below such a folder Lidarr has not told about: first seen (Unix ms).
    seen: HashMap<PathBuf, i64>,
    /// Looked at and none of ours.
    free: std::collections::HashSet<PathBuf>,
}

/// `inner` stands somewhere in the folders of `path`.
fn lies_in(path: &Path, inner: &Path) -> bool {
    let n = inner.components().count();
    let l: Vec<_> = path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .collect();
    n > 0
        && l.windows(n)
            .any(|w| w.iter().copied().eq(inner.components()))
}

/// Where a file of Lidarr's can lie below a folder of the library, by the end of its path: the library may begin above Lidarr's
/// folder (`/media` and `/data/music`) or inside it.
fn places(library: &Path, lidarr: &str, path: &str) -> Vec<PathBuf> {
    let tail = below(lidarr, path);
    let above: Vec<&str> = lidarr
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "..")
        .collect();
    let inside: Vec<_> = tail.components().collect();
    let longer = (0..=above.len()).rev().map(|n| {
        let front: PathBuf = above[n..].iter().collect();
        library.join(front).join(&tail)
    });
    // Artist, album and file always have to fit.
    let shorter = (1..=inside.len().saturating_sub(3))
        .map(|n| library.join(inside[n..].iter().collect::<PathBuf>()));
    longer.chain(shorter).collect()
}

/// Everything that decides whether a file may go, read just now.
pub(super) struct Look<'a> {
    /// Who asked for the song.
    pub wanted: &'a MusicRequest,
    /// Every file the songs of the album had at some time.
    pub past: &'a [SongPast],
    pub one: &'a One,
    pub album: &'a AlbumNow,
    /// The file with the song. `None`: it did not come, others of the same download did.
    pub song: Option<&'a AlbumFile>,
    /// By Lidarr's history: which download each file came from.
    pub from: &'a [(i64, String)],
    /// What everybody else asked for and nobody turned down.
    pub others: &'a [MusicRequest],
    /// Title and recording of every song a playlist still misses.
    pub missed: &'a [(String, Option<String>)],
}

/// A title without what stands behind it: "Song - 2011 Remaster" and "Song (Live)" are "song".
fn bare(title: &str) -> String {
    let t = title.to_lowercase();
    let end = [" - ", "(", "["]
        .iter()
        .filter_map(|p| t.find(p))
        .filter(|i| *i > 0)
        .min();
    t[..end.unwrap_or(t.len())]
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

impl Look<'_> {
    /// Why nothing at all may go.
    pub fn stays_whole(&self) -> Option<&'static str> {
        let Some(pin) = &self.one.pin else {
            return Some("the album comes for somebody else");
        };
        if self.album.any || !self.album.release_mbid.eq_ignore_ascii_case(pin) {
            return Some("somebody chose another edition in Lidarr");
        }
        if self.album.watched {
            return Some("Lidarr still watches the album");
        }
        let whole = |r: &MusicRequest| match r.kind {
            MusicRequestKind::Album => r.mbid.eq_ignore_ascii_case(&self.album.mbid),
            MusicRequestKind::Artist => r.mbid.eq_ignore_ascii_case(&self.album.artist_mbid),
            MusicRequestKind::Track => false,
        };
        self.others
            .iter()
            .any(whole)
            .then_some("somebody asked for the whole album")
    }

    /// `Err`: why this file stays. `used` tells whether anybody played, liked or listed it.
    pub fn may_go(
        &self,
        f: &AlbumFile,
        used: impl Fn() -> bool,
    ) -> std::result::Result<(), &'static str> {
        if let Some(why) = self.stays_whole() {
            return Err(why);
        }
        let mine = |s: &SongOn| {
            s.recording.eq_ignore_ascii_case(&self.wanted.mbid)
                || is_title_song(&s.title, &self.wanted.title, 0)
        };
        if f.songs.iter().any(mine) {
            return Err("it is the song");
        }
        let is = |s: &AlbumFile| f.id == s.id || f.path.to_lowercase() == s.path.to_lowercase();
        if self.song.is_some_and(is) {
            return Err("it is the song");
        }
        if self.one.files.contains(&f.id) {
            return Err("it was there before");
        }
        if f.songs.is_empty() || f.songs.iter().any(|s| s.recording.is_empty()) {
            return Err("nobody knows what is in it");
        }
        // A better file in the place of an old one has a new number.
        if f.songs.iter().any(|s| self.one.had.contains(&s.recording)) {
            return Err("the song was there before");
        }
        let before = |p: &SongPast| {
            let ours = p.from.as_ref().is_some_and(|d| self.one.loads.contains(d));
            let unknown = p.recording.is_empty() && p.title.is_empty();
            let same = |s: &SongOn| {
                s.recording.eq_ignore_ascii_case(&p.recording) || bare(&s.title) == bare(&p.title)
            };
            !ours && (unknown || f.songs.iter().any(same))
        };
        if self.past.iter().any(before) {
            return Err("the song had another file before");
        }
        let mut from = self.from.iter().filter(|(id, _)| *id == f.id).peekable();
        if from.peek().is_none() || !from.all(|(_, d)| self.one.loads.contains(d)) {
            return Err("nobody can prove that this request brought it");
        }
        let asked = |r: &MusicRequest| {
            r.kind == MusicRequestKind::Track
                && f.songs.iter().any(|s| {
                    s.recording.eq_ignore_ascii_case(&r.mbid)
                        || is_title_song(&s.title, &r.title, 0)
                })
        };
        if self.others.iter().any(asked) {
            return Err("somebody asked for this song");
        }
        // A playlist from a file waits for it, asked for or not. Its title may be written in another way: in doubt it stays.
        let missed = |(title, recording): &(String, Option<String>)| {
            f.songs.iter().any(|s| {
                let same = recording.as_deref();
                same.is_some_and(|r| r.eq_ignore_ascii_case(&s.recording))
                    || bare(title) == bare(&s.title)
            })
        };
        if self.missed.iter().any(missed) {
            return Err("a playlist waits for this song");
        }
        if used() {
            return Err("somebody uses it");
        }
        Ok(())
    }
}

fn song_in<'a>(now: &'a AlbumNow, r: &MusicRequest, one: &One) -> Option<&'a AlbumFile> {
    let t = find_song(&now.songs, &r.mbid, &r.title, one.length_ms, true)?;
    now.files.iter().find(|f| t.file > 0 && f.id == t.file)
}

impl MusicRequests {
    /// Single songs also through Lidarr: where the releases of a song are asked for, and how the library hears of a folder.
    #[must_use]
    pub fn with_songs(
        mut self,
        info: Arc<dyn MusicAlbumInfo>,
        ingest: Arc<dyn ImportTrigger>,
    ) -> Self {
        self.song_wiring = Some(SongWiring {
            info,
            ingest,
            places: Arc::default(),
        });
        self
    }

    /// Lidarr is connected and can be asked for one song.
    pub(in crate::music) fn lidarr_songs(&self) -> bool {
        self.song_wiring.is_some() && self.lidarr_live()
    }

    // ---- what a request says ----

    fn song_froms(&self) -> Result<BTreeMap<String, SongFrom>> {
        let v = self.c.settings.get(FROM_KEY)?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Where the songs of these requests come from, as far as that is known.
    pub fn songs_from(&self, rows: &[MusicRequest]) -> HashMap<Id, SongFrom> {
        if !rows.iter().any(|r| r.kind == MusicRequestKind::Track) {
            return HashMap::new();
        }
        let mut all = self.song_froms().unwrap_or_default();
        rows.iter()
            .filter_map(|r| Some((r.id, all.remove(&r.id.to_string())?)))
            .collect()
    }

    fn note_from(&self, w: &LidarrWiring, id: Id, from: SongFrom) -> Result<()> {
        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.song_froms()?;
        if all.get(&id.to_string()) == Some(&from) {
            return Ok(());
        }
        // Those of deleted requests go with the next one.
        all.retain(|k, _| k.parse().is_ok_and(|i| self.c.repo.get(i).is_ok()));
        all.insert(id.to_string(), from);
        let v = serde_json::to_value(&all).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(FROM_KEY, v, self.now())
    }

    fn note_others(&self, w: &LidarrWiring, id: Id, others: u32) -> Result<()> {
        match self.song_froms()?.remove(&id.to_string()) {
            Some(from) if from.other_songs != others => self.note_from(
                w,
                id,
                SongFrom {
                    other_songs: others,
                    ..from
                },
            ),
            _ => Ok(()),
        }
    }

    // ---- what the library does not see yet ----

    /// Asked by the scanner for every music file it finds: `true` keeps it out for now.
    pub fn holds_back(&self, path: &Path) -> bool {
        let now = self.now();
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if h.jobs.is_none() {
            let Ok(st) = self.l_state() else {
                return false;
            };
            let open = st.jobs.into_iter().filter_map(|(k, j)| {
                let one = j.one.filter(|o| o.pin.is_some() && o.stay.is_none())?;
                Some((k, Out::of(&one)))
            });
            h.jobs = Some(open.collect());
        }
        let jobs = h.jobs.iter().flatten();
        let (mut listed, mut near) = (false, false);
        for (_, o) in jobs {
            // A song somebody asked for is never kept out, also when it came beside another one.
            if o.show.as_ref().is_some_and(|f| path.ends_with(f)) {
                return false;
            }
            listed |= o.hide.iter().any(|f| path.ends_with(f));
            near |= lies_in(path, &o.dir);
        }
        if listed {
            h.seen.entry(path.to_owned()).or_insert(now);
            return true;
        }
        if !near || h.free.contains(path) {
            return false;
        }
        let first = *h.seen.entry(path.to_owned()).or_insert(now);
        now - first < UNKNOWN_MS
    }

    /// Lidarr told at `asked` which files of the album are there: the others in the folder are none of ours.
    fn keep_out(&self, key: &str, one: &One, asked: Option<i64>) {
        let now = self.now();
        let mut scan: Vec<PathBuf> = Vec::new();
        {
            let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if h.jobs.is_none() {
                return; // read with the first question
            }
            let keep = one.pin.is_some() && one.stay.is_none();
            if let Some(jobs) = &mut h.jobs {
                if keep {
                    jobs.insert(key.to_owned(), Out::of(one));
                } else {
                    jobs.remove(key);
                }
            }
            let jobs: Vec<_> = h.jobs.iter().flatten().map(|(_, j)| j.clone()).collect();
            let over: Vec<PathBuf> = h
                .seen
                .iter()
                .filter(|(p, first)| {
                    if jobs
                        .iter()
                        .any(|o| o.show.as_ref().is_some_and(|f| p.ends_with(f)))
                    {
                        return true;
                    }
                    let listed = jobs.iter().any(|o| o.hide.iter().any(|f| p.ends_with(f)));
                    let near = jobs.iter().any(|o| lies_in(p, &o.dir));
                    let told = asked.is_some_and(|a| a - **first >= KNOWN_MS);
                    !listed && (!near || told || now - **first >= UNKNOWN_MS)
                })
                .map(|(p, _)| p.clone())
                .collect();
            for p in over {
                h.seen.remove(&p);
                if let Some(d) = p.parent().filter(|d| !scan.iter().any(|s| s == d)) {
                    scan.push(d.to_owned());
                }
                h.free.insert(p);
            }
            if jobs.is_empty() {
                h.free.clear();
            }
        }
        for d in scan {
            self.scan_song(d);
        }
    }

    fn scan_song(&self, folder: PathBuf) {
        if let Some(s) = &self.song_wiring {
            s.ingest.scan(folder);
        }
    }

    /// The request is over or gone: nothing is kept out for it any more.
    pub(super) fn let_go_of(&self, key: &str) {
        self.keep_out(key, &One::default(), None);
    }

    // ---- sending ----

    async fn song_places(&self, r: &MusicRequest) -> Result<Vec<SongPlace>> {
        let Some(s) = self.song_wiring.clone() else {
            return Ok(Vec::new());
        };
        let known = |s: &SongWiring| {
            let all = s.places.lock().unwrap_or_else(|e| e.into_inner());
            all.get(&r.mbid).cloned()
        };
        if let Some(l) = known(&s) {
            return Ok(l);
        }
        let l = s.info.song_places(&r.mbid).await?;
        let mut all = s.places.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() >= 500 {
            all.clear();
        }
        all.insert(r.mbid.clone(), l.clone());
        Ok(l)
    }

    /// Its releases under another recording of the same song.
    async fn same_song_places(&self, r: &MusicRequest) -> Result<Vec<SongPlace>> {
        let (Some(s), Some(artist)) = (self.song_wiring.clone(), r.artist.as_deref()) else {
            return Ok(Vec::new());
        };
        let key = format!("same {}", r.mbid);
        let known = {
            let all = s.places.lock().unwrap_or_else(|e| e.into_inner());
            all.get(&key).cloned()
        };
        if let Some(l) = known {
            return Ok(l);
        }
        let l = s.info.same_song_places(&r.mbid, &r.title, artist).await?;
        let mut all = s.places.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(key, l.clone());
        Ok(l)
    }

    /// Sends an approved request for one song.
    pub(super) async fn send_song(
        &self,
        w: &LidarrWiring,
        r: MusicRequest,
        cfg: &Stored,
        api: &dyn LidarrApi,
    ) -> Result<(MusicRequest, bool)> {
        if self.have_track(&r.mbid) {
            return Ok((self.song_ends(r)?, false));
        }
        let Ok(places) = self.song_places(&r).await else {
            return Ok((self.hold(r, MB_SILENT)?, false));
        };
        // Its own releases are of no use: the same song by the same artist, as another recording.
        let (places, again) = if places.iter().any(|p| p.grade == 0) {
            (places, true)
        } else {
            let Ok(others) = self.same_song_places(&r).await else {
                return Ok((self.hold(r, MB_SILENT)?, false));
            };
            let plain = others.iter().any(|p| p.grade == 0);
            let both = if plain || places.is_empty() {
                others.into_iter().chain(places).collect()
            } else {
                places.into_iter().chain(others).collect::<Vec<_>>()
            };
            (both, false)
        };
        if places.is_empty() {
            return Ok((self.fail(r, super::super::NO_SINGLE_SONGS)?, false));
        }
        if let Some(file) = self.song_by_name(w, &r, &places[0]) {
            let group = &places[0].group;
            w.avail
                .link_song(&file, group, &r.title, &r.mbid, self.now())?;
            return Ok((self.song_ends(r)?, false));
        }
        let places = self.shared_first(w, &r, places).await?;
        let st = self.l_state()?;
        let (key, all) = (r.id.to_string(), self.every(None)?);
        let on_way = |x: &MusicRequest| {
            matches!(
                x.state,
                RequestState::Approved
                    | RequestState::Processing
                    | RequestState::PartiallyAvailable
            )
        };
        // It comes anyway, with an album somebody waits for.
        let coming = places.iter().find(|p| {
            all.iter()
                .any(|x| x.kind == MusicRequestKind::Album && x.mbid == p.group && on_way(x))
        });
        if let Some(p) = coming {
            let one = One {
                length_ms: p.length_ms,
                since: self.now(),
                ..One::default()
            };
            return Ok((
                self.song_sent(w, r, cfg, p, 0, None, false, one, false)?,
                false,
            ));
        }
        // Another song of the same album is being fetched: this one comes with it.
        match self.join(&r, cfg, api, &places).await {
            Ok(Some((p, job))) => {
                let (album, search, ours) = (job.album, job.search, job.switched_on);
                let one = job.one.clone().unwrap_or_default();
                self.hold_from(&key, &one);
                let id = r.id;
                let r =
                    self.song_sent(w, r, cfg, p, album, search, ours, one, api.drops_files())?;
                self.l_edit(w, |s| {
                    if let Some(j) = s.jobs.get_mut(&id.to_string()) {
                        (j.grabs, j.again, j.settled) = (job.grabs, job.again, job.settled);
                    }
                })?;
                return Ok((r, false));
            }
            Ok(None) => {}
            Err(Stop::Lidarr(e)) => return self.sent_badly(w, api, r, e).await,
            Err(Stop::Own(e)) => return Err(e),
        }
        // Its edition lacks this song: two editions at once do not go.
        let busy = |p: &SongPlace| {
            st.jobs.iter().any(|(k, j)| {
                let other = *k != key && j.mbid == p.group && j.url == cfg.url;
                let pinned = j.one.as_ref().is_some_and(|o| o.pin.is_some());
                let open = all.iter().any(|x| x.id.to_string() == *k && on_way(x));
                other && pinned && open
            })
        };
        let one_each = |l: Vec<SongPlace>, but: &[SongPlace]| {
            let mut groups: Vec<SongPlace> = Vec::new();
            for p in l {
                if !groups.iter().chain(but).any(|g| g.group == p.group) {
                    groups.push(p);
                }
            }
            groups.truncate(TRIES);
            groups
        };
        let mut next = one_each(places, &[]);
        let mut tried: Vec<SongPlace> = Vec::new();
        let mut again = again;
        loop {
            if next.is_empty() && again {
                again = false;
                let Ok(l) = self.same_song_places(&r).await else {
                    return Ok((self.hold(r, MB_SILENT)?, false));
                };
                next = one_each(l, &tried);
            }
            if next.is_empty() {
                break;
            }
            let p = &next.remove(0);
            tried.push(p.clone());
            if busy(p) {
                return Ok((r, false));
            }
            match self.send_to(w, &r, cfg, api, p).await {
                Ok(Some((album, search, ours, one))) => {
                    let r =
                        self.song_sent(w, r, cfg, p, album, search, ours, one, api.drops_files())?;
                    return Ok((r, false));
                }
                Ok(None) => {}
                // Lidarr's catalogue lacks some.
                Err(Stop::Lidarr(ArrError::Invalid(m)))
                    if m.contains("does not know this album") => {}
                Err(Stop::Lidarr(e)) => return self.sent_badly(w, api, r, e).await,
                Err(Stop::Own(e)) => return Err(e),
            }
        }
        let note = "Lidarr kennt keine Veröffentlichung mit diesem Song.";
        Ok((self.fail(r, note)?, false))
    }

    /// The releases of a song with those first that bring most of the other songs somebody waits for: one download instead of
    /// several. Samplers and the like gain nothing by it.
    async fn shared_first(
        &self,
        w: &LidarrWiring,
        r: &MusicRequest,
        mut places: Vec<SongPlace>,
    ) -> Result<Vec<SongPlace>> {
        if places.len() < 2 {
            return Ok(places);
        }
        let mut count: HashMap<String, usize> = HashMap::new();
        let plain = |l: &[SongPlace]| -> Vec<String> {
            let l = l.iter().filter(|p| p.grade == 0);
            l.map(|p| p.release.clone()).collect()
        };
        let mine: std::collections::BTreeSet<String> = plain(&places).into_iter().collect();
        for x in self.every(Some(RequestState::Approved))? {
            if x.id == r.id || x.kind != MusicRequestKind::Track {
                continue;
            }
            // They are looked up anyway when it is their turn.
            let Ok(l) = self.song_places(&x).await else {
                break;
            };
            let l: std::collections::BTreeSet<String> = plain(&l).into_iter().collect();
            for id in l.intersection(&mine) {
                *count.entry(id.clone()).or_default() += 1;
            }
        }
        // The rest of a playlist has not been looked up: of each song only the name of its album is known.
        let artist = bare(r.artist.as_deref().unwrap_or_default());
        let awaited = w.avail.songs_awaited()?;
        for p in places.iter().filter(|p| p.grade == 0) {
            let title = bare(&p.title);
            let same = awaited.iter().filter(|(song, by, album)| {
                bare(album) == title
                    && !title.is_empty()
                    && bare(by) == artist
                    && bare(song) != bare(&r.title)
            });
            // An edition of one song has no other.
            let n = same.count().min(p.tracks.saturating_sub(1) as usize);
            *count.entry(p.release.clone()).or_default() += n;
        }
        let gain = |p: &SongPlace| match p.grade {
            0 => count.get(&p.release).copied().unwrap_or(0),
            _ => 0,
        };
        places.sort_by_key(|p| std::cmp::Reverse(gain(p)));
        Ok(places)
    }

    /// The requests for other songs that wait for the same album in Lidarr and are not through.
    fn mates(&self, key: &str, url: &str, group: &str) -> Result<Vec<(MusicRequest, Job)>> {
        let mut out = Vec::new();
        for (k, j) in self.l_state()?.jobs {
            let waits = j.one.as_ref().is_some_and(|o| o.stay.is_none());
            if k == key || j.url != url || j.mbid != group || j.album <= 0 || !waits {
                continue;
            }
            match k.parse().map(|id| self.c.repo.get(id)) {
                Ok(Ok(r)) if r.state == RequestState::Processing => out.push((r, j)),
                Ok(Err(EngineError::NotFound)) | Ok(Ok(_)) | Err(_) => {}
                Ok(Err(e)) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Is an album on its way for somebody else's song, in an edition that has this one too? Then nothing is searched: the
    /// place of the song, and the job of the other one as the new one starts with it.
    async fn join<'a>(
        &self,
        r: &MusicRequest,
        cfg: &Stored,
        api: &dyn LidarrApi,
        places: &'a [SongPlace],
    ) -> std::result::Result<Option<(&'a SongPlace, Job)>, Stop> {
        let key = r.id.to_string();
        let mut seen: Vec<&str> = Vec::new();
        for p in places {
            if seen.contains(&p.group.as_str()) {
                continue;
            }
            seen.push(&p.group);
            let Some((_, mut job)) = self.mates(&key, &cfg.url, &p.group)?.into_iter().next()
            else {
                continue;
            };
            let Some(one) = job.one.take() else { continue };
            let now = match api.album_now(job.album).await {
                Ok(a) => a,
                Err(ArrError::NotFound) => continue,
                Err(e) => return Err(e.into()),
            };
            let same = now.mbid.eq_ignore_ascii_case(&p.group)
                && one
                    .pin
                    .as_ref()
                    .is_none_or(|pin| !now.any && now.release_mbid.eq_ignore_ascii_case(pin));
            if !same || find_song(&now.songs, &r.mbid, &r.title, p.length_ms, true).is_none() {
                continue;
            }
            job.one = Some(One {
                length_ms: p.length_ms,
                show: None,
                came: None,
                idle: None,
                drops: 0,
                ..one
            });
            return Ok(Some((p, job)));
        }
        Ok(None)
    }

    /// The song of `key` is in the library, and others wait for songs of the same download: they clean up. From now on the
    /// song counts as one that was there before.
    fn leave_to(
        &self,
        w: &LidarrWiring,
        key: &str,
        mates: &[(MusicRequest, Job)],
        song: &AlbumFile,
        loads: &[String],
    ) -> Result<()> {
        self.l_edit(w, |s| {
            for (m, _) in mates {
                let Some(o) = s
                    .jobs
                    .get_mut(&m.id.to_string())
                    .and_then(|j| j.one.as_mut())
                else {
                    continue;
                };
                o.heir = true;
                o.files.push(song.id);
                o.had.extend(song.songs.iter().map(|x| x.recording.clone()));
                for d in loads {
                    if !o.loads.contains(d) {
                        o.loads.push(d.clone());
                    }
                }
            }
            if let Some(j) = s.jobs.get_mut(key) {
                // The album is theirs to switch off.
                (j.switched_on, j.settled) = (false, true);
                if let Some(o) = &mut j.one {
                    o.stay = Some(0);
                    o.hide.clear();
                }
            }
        })
    }

    /// The file of the library that is this song, where its tags carry no ids: artist, title and length have to fit.
    fn song_by_name(&self, w: &LidarrWiring, r: &MusicRequest, p: &SongPlace) -> Option<PathBuf> {
        let want = SongWanted {
            artist: 0,
            album: 0,
            title: r.title.clone(),
            artist_name: r.artist.clone()?,
            slots: vec![SongSlot {
                release: 0,
                track: 0,
                title: r.title.clone(),
                length_ms: Some(p.length_ms).filter(|l| *l > 0)?,
                recording: None,
                songs: p.tracks,
                chosen: true,
                there: false,
                begun: false,
            }],
        };
        Self::songs_like(w, &r.title)
            .into_iter()
            .find(|t| {
                let f = SongFile {
                    path: t.path.to_string_lossy().into_owned(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    length_ms: t.length_ms,
                    ..SongFile::default()
                };
                t.length_ms > 0 && place(&want, &f, "").is_ok()
            })
            .map(|t| t.path)
    }

    /// Tells Lidarr to fetch the song with this album. `None`: no edition of it has the song, and Lidarr forgets it again.
    async fn send_to(
        &self,
        w: &LidarrWiring,
        r: &MusicRequest,
        cfg: &Stored,
        api: &dyn LidarrApi,
        p: &SongPlace,
    ) -> std::result::Result<Option<(i64, Option<i64>, bool, One)>, Stop> {
        let key = r.id.to_string();
        let st = self.l_state()?;
        let same = |j: &&Job| j.url == cfg.url && j.mbid == p.group && j.switched_on;
        // Sent before and broken off, or taken back a moment ago: then it is on because of us.
        let old = st.jobs.get(&key).filter(same).cloned();
        let was_ours = old.is_some() || st.stops.values().any(|j| same(&j));
        let begun = st.adding.into_values();
        let begun = begun
            .filter(|a| a.is(&cfg.url, &p.group))
            .map(|a| a.artist_too)
            .reduce(|a, b| a || b);
        let add = AddAlbum {
            mbid: p.group.clone(),
            quality_profile_id: cfg.quality_profile_id,
            metadata_profile_id: cfg.metadata_profile_id,
            root_folder: cfg.root_folder.clone(),
            asked: self.asked_for()?,
            begun,
            search: false,
        };
        let opens = self.opens(w, r.id, &cfg.url, &p.group, false);
        let sent = api.add_album_told(&add, opens).await?;
        let ours = sent.switched_on || was_ours;
        let now = api.album_now(sent.id).await?;
        let old = old.and_then(|j| j.one).unwrap_or_default();
        let mut one = One {
            pin: None,
            length_ms: p.length_ms,
            since: self.now(),
            loads: old.loads,
            event: old.event,
            dir: below(&cfg.root_folder, &format!("{}/x", now.artist_dir))
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            ..One::default()
        };
        if old.since > 0 {
            // What stood there before the first try counts.
            (one.files, one.had, one.since) = (old.files, old.had, old.since);
        } else {
            one.event = api.last_event(sent.id).await?;
            one.files = now.files.iter().map(|f| f.id).collect();
            let had = now.files.iter().flat_map(|f| &f.songs);
            one.had = had.map(|s| s.recording.clone()).collect();
        }
        if let Some(song) = song_in(&now, r, &one) {
            one.stay = Some(Self::beside(&now, Some(song)));
            // Lidarr has it; the library reads it soon. The rest of the album is not wanted.
            if ours {
                api.unwatch(sent.id).await?;
            }
            return Ok(Some((sent.id, None, false, one)));
        }
        // An album somebody else watches keeps its editions, and so does one with files on another edition.
        let on_it = find_song(&now.songs, &r.mbid, &r.title, one.length_ms, true).is_some();
        if ours && (now.files.is_empty() || on_it) {
            let pin = SongPin {
                mbid: p.group.clone(),
                release: if now.files.is_empty() {
                    p.release.clone()
                } else {
                    now.release_mbid.clone()
                },
                recording: r.mbid.clone(),
                title: r.title.clone(),
                length_ms: p.length_ms,
            };
            // Written down first: whoever wants the whole album later has to find the way back.
            self.l_edit(w, |s| {
                s.pins.entry(p.group.clone()).or_insert(Was {
                    url: cfg.url.clone(),
                    release: now.release,
                });
            })?;
            let Some(pinned) = api.pin_song(sent.id, &pin).await? else {
                self.l_edit(w, |s| {
                    s.pins.remove(&p.group);
                    Self::l_to_stop(s, &key);
                })?;
                return Ok(None);
            };
            one.pin = Some(pinned.release_mbid);
        }
        // Before the search: from here on something may come.
        self.hold_from(&key, &one);
        let search = match api.search_album(sent.id, &p.group).await {
            Ok(s) => s,
            Err(e) if e.may_be_done() => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Some((sent.id, search, ours, one)))
    }

    fn hold_from(&self, key: &str, one: &One) {
        {
            // So that a library that asked before knows of it.
            let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(jobs) = h.jobs.as_mut().filter(|_| one.pin.is_some()) {
                jobs.insert(key.to_owned(), Out::of(one));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn song_sent(
        &self,
        w: &LidarrWiring,
        mut r: MusicRequest,
        cfg: &Stored,
        p: &SongPlace,
        album: i64,
        search: Option<i64>,
        ours: bool,
        one: One,
        drops: bool,
    ) -> Result<MusicRequest> {
        let others = match one.stay {
            Some(n) => n,
            None if one.pin.is_some() && drops => 0,
            None => p.tracks.saturating_sub(1),
        };
        let from = SongFrom {
            release_group: p.group.clone(),
            release_title: p.title.clone(),
            primary_type: p.primary_type.clone(),
            other_songs: others,
        };
        self.note_from(w, r.id, from)?;
        let job = Job {
            url: cfg.url.clone(),
            mbid: p.group.clone(),
            album,
            artist: None,
            of: None,
            artist_on: None,
            // Only what we switched on has to be on.
            settled: !ours,
            search,
            switched_on: ours,
            grabs: None,
            again: None,
            stopped_at: None,
            song: false,
            place: None,
            why: None,
            turned: 0,
            look: None,
            one: Some(one),
        };
        let id = r.id;
        self.l_edit(w, |s| s.note(id, job))?;
        self.step(&mut r, &RequestEvent::Sent)?;
        r.error = None;
        if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
            return self.c.repo.get(id);
        }
        self.emit(id);
        Ok(r)
    }

    /// Somebody wants the whole album now: every edition is right again.
    pub(super) async fn whole_again(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        url: &str,
        group: &str,
    ) -> std::result::Result<(), ArrError> {
        let was = self.l_state().ok().and_then(|s| s.pins.get(group).cloned());
        let Some(was) = was.filter(|p| p.url == url) else {
            return Ok(());
        };
        api.any_release(group, was.release).await?;
        let freed = self.l_edit(w, |s| {
            s.pins.remove(group);
            let mut keys = Vec::new();
            for (k, j) in s.jobs.iter_mut().filter(|(_, j)| j.mbid == group) {
                if let Some(o) = &mut j.one {
                    o.pin = None;
                    keys.push(k.clone());
                }
            }
            keys
        });
        for k in freed.unwrap_or_default() {
            self.let_go_of(&k);
        }
        Ok(())
    }

    // ---- following ----

    fn edit_one(
        &self,
        w: &LidarrWiring,
        key: &str,
        f: impl FnOnce(&mut Job, &mut One),
    ) -> Result<()> {
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(key)
                && let Some(mut o) = j.one.take()
            {
                f(j, &mut o);
                j.one = Some(o);
            }
        })
    }

    /// The song is in the library: the request is over.
    fn song_ends(&self, mut r: MusicRequest) -> Result<MusicRequest> {
        let was = r.state;
        self.step(&mut r, &RequestEvent::Library(Have::All))?;
        r.error = None;
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(r.id);
        }
        self.let_go_of(&r.id.to_string());
        self.c.repo.get(r.id)
    }

    /// Looks at one sent request for a song. Returns whether it changed.
    pub(super) async fn sync_song(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: MusicRequest,
    ) -> Result<bool> {
        let key = r.id.to_string();
        let Some(job) = self.l_state()?.jobs.remove(&key) else {
            return Ok(false);
        };
        let Some(one) = job.one.clone() else {
            return Ok(false);
        };
        let done = self.follow_song(w, api, r, &job, one).await;
        match done {
            Ok(b) => Ok(b),
            Err(Stop::Own(e)) => Err(e),
            Err(Stop::Lidarr(e)) => {
                tracing::warn!(error = %e, "looking after a requested song failed");
                self.sync_failed(w, &e);
                Ok(false)
            }
        }
    }

    async fn follow_song(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: MusicRequest,
        job: &Job,
        mut one: One,
    ) -> std::result::Result<bool, Stop> {
        let (key, now) = (r.id.to_string(), self.now());
        // Nothing of ours came yet, so it is somebody else's file: ours need not come any more.
        let here = self.have_track(&r.mbid);
        if here && (one.pin.is_none() || one.stay.is_some()) {
            return Ok(self.song_ends(r)?.state == RequestState::Available);
        }
        let (Some(api), Ok((cfg, _))) = (api, self.live_config(w)) else {
            self.keep_out(&key, &one, None);
            return Ok(false);
        };
        if cfg.url != job.url {
            return Ok(false);
        }
        let album = if job.album > 0 {
            job.album
        } else {
            match api.numbers(&job.mbid, false).await? {
                Some((album, _)) => album,
                None => return self.alone_again(r, &job.mbid),
            }
        };
        let st = match api.album_now(album).await {
            Ok(a) if a.mbid.eq_ignore_ascii_case(&job.mbid) => a,
            Ok(_) | Err(ArrError::NotFound) => {
                if r.state != RequestState::Processing || now - r.updated_at < GONE_GRACE_MS {
                    return Ok(false);
                }
                let note = engine_domain::requests::REMOVED_IN_LIDARR;
                self.fail(r, note)?;
                self.let_go_of(&key);
                return Ok(true);
            }
            Err(e) => return Err(e.into()),
        };
        // What came because of us so far.
        for d in job.grabs.iter().flatten() {
            if !one.loads.contains(d) {
                one.loads.push(d.clone());
            }
        }
        let mates = self.mates(&key, &job.url, &job.mbid)?;
        for (_, j) in &mates {
            for d in j.downloads() {
                if !one.loads.contains(&d) {
                    one.loads.push(d);
                }
            }
        }
        if job.switched_on
            && one.pin.is_some()
            && let Some(event) = one.event
        {
            for d in api.watch_grabs(album, event).await? {
                if !one.loads.contains(&d) {
                    one.loads.push(d);
                }
            }
        }
        let song = song_in(&st, &r, &one);
        if one.pin.is_some() && one.stay.is_none() {
            // Whose download it was may not be known yet.
            let searching =
                job.grabs.is_none() && job.search.is_some() && now - one.since < IMPORT_MS;
            self.note_foreign(api, album, &st, searching, &mut one)
                .await?;
            one.show = song.map(|f| below(&cfg.root_folder, &f.path));
            one.hide = st
                .files
                .iter()
                .filter(|f| !one.files.contains(&f.id) && song.is_none_or(|s| s.id != f.id))
                .map(|f| below(&cfg.root_folder, &f.path))
                .collect();
            self.keep_out(&key, &one, Some(now));
        } else {
            one.hide.clear();
        }
        {
            let o = one.clone();
            self.edit_one(w, &key, |_, x| {
                (x.loads, x.hide, x.show) = (o.loads, o.hide, o.show);
                (x.files, x.had) = (o.files, o.had);
            })?;
        }
        let queue = api.queued().await?;
        let rows: Vec<&Queued> = queue.iter().filter(|q| q.album == album).collect();
        // A whole download for this album alone: nobody else waits for something in it.
        let ours = |q: &Queued| {
            !q.download.is_empty()
                && one.loads.contains(&q.download)
                && queue
                    .iter()
                    .all(|o| o.download != q.download || o.album == album)
        };
        if let Some(song) = song {
            if one.came.is_none() {
                one.came = Some(now);
                self.edit_one(w, &key, |_, o| o.came = Some(now))?;
            }
            let waiting: Vec<_> = mates
                .iter()
                .filter(|(_, j)| j.one.as_ref().is_some_and(|o| o.pin.is_some()))
                .cloned()
                .collect();
            if one.pin.is_some() && one.stay.is_none() && !waiting.is_empty() {
                if !self.song_read(w, &cfg, &r, &job.mbid, song)? {
                    return Ok(false);
                }
                self.leave_to(w, &key, &waiting, song, &one.loads)?;
                return Ok(self.song_ends(r)?.state == RequestState::Available);
            }
            if one.pin.is_some() && one.stay.is_none() {
                for q in rows.iter().filter(|q| q.stuck.is_some() && ours(q)) {
                    api.turn_down(q.row, false).await?;
                }
                let loads = rows.iter().any(|q| q.stuck.is_none());
                if loads && now - one.came.unwrap_or(now) < IMPORT_MS {
                    return Ok(false); // the others are still being put away
                }
                if job.grabs.is_none() && job.search.is_some() && now - one.since < IMPORT_MS {
                    return Ok(false); // whose download it was is not known yet
                }
                // Nothing goes before the library has read the song itself.
                if !self.song_read(w, &cfg, &r, &job.mbid, song)? {
                    return Ok(false);
                }
                let Some(stay) = self
                    .clear_beside(w, api, &cfg, &r, album, Some(song), &one)
                    .await?
                else {
                    return Ok(false);
                };
                one.stay = Some(stay);
                self.edit_one(w, &key, |j, o| {
                    o.stay = Some(stay);
                    o.hide.clear();
                    // It is off again, and stays so.
                    (j.switched_on, j.settled) = (false, true);
                })?;
                self.note_others(w, r.id, stay)?;
                self.keep_out(&key, &one, None);
            }
            return Ok(self.song_read(w, &cfg, &r, &job.mbid, song)?
                && self.song_ends(r)?.state == RequestState::Available);
        }
        if here {
            // It came another way. What is still on its way for it ends.
            self.lidarr_stop(&r);
            return Ok(self.song_ends(r)?.state == RequestState::Available);
        }
        if r.state == RequestState::Failed {
            return Ok(false);
        }
        if one.pin.is_none() && !job.switched_on && job.album == 0 {
            return self.alone_again(r, &job.mbid);
        }
        self.keep_pin(api, &r, &st, album, &one).await?;
        // One of those who still wait for a song of the album looks after the download for all of them.
        let mut waiting = Vec::new();
        for (m, j) in mates {
            let Some(o) = j.one else { continue };
            if song_in(&st, &m, &o).is_none() {
                waiting.push((m, o));
            }
        }
        self.song_waits(
            w, api, r, job, &cfg, &one, &st, album, &rows, ours, &waiting,
        )
        .await
    }

    /// The album this song was to come with is not wanted any more: then it goes its own way.
    fn alone_again(&self, mut r: MusicRequest, group: &str) -> std::result::Result<bool, Stop> {
        let open = self.every(None)?.into_iter().any(|x| {
            x.kind == MusicRequestKind::Album
                && x.mbid == group
                && matches!(
                    x.state,
                    RequestState::Approved
                        | RequestState::Processing
                        | RequestState::PartiallyAvailable
                )
        });
        if open || r.state != RequestState::Processing {
            return Ok(false);
        }
        r.state = RequestState::Approved;
        r.updated_at = self.now();
        r.error = None;
        let done = self.c.repo.update_if_state(&r, RequestState::Processing)?;
        if done {
            self.emit(r.id);
        }
        Ok(done)
    }

    /// A refresh that ran while we chose the edition may write back the old one, and an edition that is gone from MusicBrainz
    /// hands over to the biggest. As long as nothing came it is chosen once more.
    async fn keep_pin(
        &self,
        api: &dyn LidarrApi,
        r: &MusicRequest,
        st: &AlbumNow,
        album: i64,
        one: &One,
    ) -> std::result::Result<(), Stop> {
        let Some(pin) = &one.pin else { return Ok(()) };
        if !st.any && st.release_mbid.eq_ignore_ascii_case(pin) {
            return Ok(());
        }
        let asked = self.every(None)?.into_iter().any(|x| {
            let whole = match x.kind {
                MusicRequestKind::Album => x.mbid.eq_ignore_ascii_case(&st.mbid),
                MusicRequestKind::Artist => x.mbid.eq_ignore_ascii_case(&st.artist_mbid),
                MusicRequestKind::Track => false,
            };
            whole && !matches!(x.state, RequestState::Declined)
        });
        if asked || st.files.iter().any(|f| !one.files.contains(&f.id)) {
            return Ok(());
        }
        let again = SongPin {
            mbid: st.mbid.clone(),
            release: pin.clone(),
            recording: r.mbid.clone(),
            title: r.title.clone(),
            length_ms: one.length_ms,
        };
        if let Some(p) = api.pin_song(album, &again).await?
            && let Some(w) = &self.lidarr
        {
            self.edit_one(w, &r.id.to_string(), |_, o| o.pin = Some(p.release_mbid))?;
        }
        Ok(())
    }

    /// Files that came to the album without a download of ours count as there before: a better one may take their place.
    async fn note_foreign(
        &self,
        api: &dyn LidarrApi,
        album: i64,
        st: &AlbumNow,
        searching: bool,
        one: &mut One,
    ) -> std::result::Result<(), Stop> {
        let new: Vec<_> = st
            .files
            .iter()
            .filter(|f| !one.files.contains(&f.id))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let from = api.file_downloads(album).await?;
        for f in new {
            let mut by = from.iter().filter(|(id, _)| *id == f.id).peekable();
            let known = by.peek().is_some();
            if known && (searching || by.all(|(_, d)| one.loads.contains(d))) {
                continue;
            }
            one.files.push(f.id);
            one.had.extend(f.songs.iter().map(|s| s.recording.clone()));
        }
        Ok(())
    }

    /// Something in the library speaks for a file beside a song: somebody used it or its song, reads it right now, or it has
    /// something beside it that Lidarr would delete with it. In doubt `true`.
    fn is_needed(&self, w: &LidarrWiring, lidarr: &str, f: &AlbumFile, artist: &str) -> bool {
        let tail = below(lidarr, &f.path);
        let song = |s: &SongOn| w.avail.song_used(&s.recording, &s.title, artist);
        if w.avail.file_used(&tail).unwrap_or(true)
            || f.songs.iter().any(|s| song(s).unwrap_or(true))
        {
            return true;
        }
        let (Ok(libraries), Ok(known)) = (self.c.libraries.list(), w.avail.files_ending(&[tail]))
        else {
            return true;
        };
        let here: Vec<PathBuf> = libraries
            .iter()
            .flat_map(|l| &l.roots)
            .flat_map(|root| places(root, lidarr, &f.path))
            .chain(known.into_iter().flatten())
            .filter(|at| at.is_file())
            .collect();
        // Whether it is being read and what lies beside it is only known of a file that is found.
        let found = |at: &PathBuf| at.metadata().is_ok_and(|m| m.len() == f.size);
        !here.iter().any(found)
            || here
                .iter()
                .any(|at| is_in_use(at) || beside(at).is_none_or(|l| !l.is_empty()))
    }

    /// Takes away what came beside the song, file by file, each one looked at right before. Answers how many stay; `None`:
    /// again next time.
    #[allow(clippy::too_many_arguments)]
    async fn clear_beside(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        cfg: &Stored,
        r: &MusicRequest,
        album: i64,
        song: Option<&AlbumFile>,
        one: &One,
    ) -> std::result::Result<Option<u32>, Stop> {
        let others = |me: &Self| -> Result<Vec<MusicRequest>> {
            let mut l = me.every(None)?;
            l.retain(|x| x.id != r.id && x.state != RequestState::Declined);
            Ok(l)
        };
        // Nobody may fetch it again, and the album may still be wanted as a whole: that is asked before it is switched off.
        let before = api.album_now(album).await?;
        let all = others(self)?;
        let mut still = before.clone();
        still.watched = false;
        let look = Look {
            one,
            album: &still,
            song,
            wanted: r,
            past: &[],
            from: &[],
            others: &all,
            missed: &[],
        };
        if let Some(why) = look.stays_whole() {
            tracing::info!(song = %r.title, why, "the album of a song stays as it came");
            return Ok(Some(Self::beside(&before, song)));
        }
        if !api.unwatch(album).await? {
            return Ok(None);
        }
        // The files and where they came from are two answers: they belong together only when nothing moved in between.
        let now = api.album_now(album).await?;
        let from = api.file_downloads(album).await?;
        let past = api.songs_past(album).await?;
        let again = api.album_now(album).await?;
        let the_song = |a: &AlbumNow| song_in(a, r, one).map(|f| f.id);
        if now.files != again.files
            || now.songs != again.songs
            || the_song(&now) != song.map(|s| s.id)
        {
            return Ok(None);
        }
        let mut failed = false;
        for f in now
            .files
            .iter()
            .filter(|f| song.is_none_or(|s| f.id != s.id))
        {
            let all = others(self)?;
            let missed = w.avail.songs_missed()?;
            let look = Look {
                one,
                album: &now,
                song,
                wanted: r,
                past: &past,
                from: &from,
                others: &all,
                missed: &missed,
            };
            let used = || self.is_needed(w, &cfg.root_folder, f, &now.artist_name);
            if let Err(why) = look.may_go(f, used) {
                tracing::info!(file = f.id, why, "a file beside a song stays");
                continue;
            }
            let right_now = api.album_now(album).await?;
            if !right_now.files.contains(f) || the_song(&right_now) != song.map(|s| s.id) {
                return Ok(None);
            }
            match api.drop_file(album, f.id, &f.path).await {
                Ok(_) | Err(ArrError::Unsupported) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "taking away a file beside a song failed");
                    failed = true;
                }
            }
        }
        if failed && one.drops < DROPS {
            self.edit_one(w, &r.id.to_string(), |_, o| o.drops += 1)?;
            return Ok(None);
        }
        Ok(Some(Self::beside(&api.album_now(album).await?, song)))
    }

    /// So many files the album has beside the song.
    fn beside(now: &AlbumNow, song: Option<&AlbumFile>) -> u32 {
        let other = |f: &&AlbumFile| song.is_none_or(|s| f.id != s.id);
        let n = now.files.iter().filter(other).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Lidarr has the song: has the library read its file?
    fn song_read(
        &self,
        w: &LidarrWiring,
        cfg: &Stored,
        r: &MusicRequest,
        group: &str,
        song: &AlbumFile,
    ) -> std::result::Result<bool, Stop> {
        let tail = below(&cfg.root_folder, &song.path);
        let there = w.avail.files_ending(std::slice::from_ref(&tail))?;
        if let Some([one]) = there.as_deref() {
            let named = w
                .avail
                .link_song(one, group, &r.title, &r.mbid, self.now())?;
            return Ok(named.is_some() || self.have_track(&r.mbid));
        }
        // A folder in the network tells nobody that something came.
        for lib in self.c.libraries.list()? {
            for root in lib.roots.iter().filter(|_| lib.music_enabled) {
                let at = places(root, &cfg.root_folder, &song.path);
                let at = at.into_iter().find(|at| at.is_file());
                if let Some(d) = at.as_deref().and_then(Path::parent) {
                    self.scan_song(d.to_owned());
                }
            }
        }
        Ok(false)
    }

    /// The song has no file yet.
    #[allow(clippy::too_many_arguments)]
    async fn song_waits(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: MusicRequest,
        job: &Job,
        cfg: &Stored,
        one: &One,
        st: &AlbumNow,
        album: i64,
        rows: &[&Queued],
        ours: impl Fn(&Queued) -> bool,
        mates: &[(MusicRequest, One)],
    ) -> std::result::Result<bool, Stop> {
        let (key, now) = (r.id.to_string(), self.now());
        let leads = mates.iter().all(|(m, _)| key < m.id.to_string());
        if rows.iter().any(|q| q.stuck.is_none()) {
            self.edit_one(w, &key, |_, o| o.idle = None)?;
            return Ok(self.note_nothing(r, None)?);
        }
        if let Some(q) = rows.first() {
            if !leads || !Self::sort_due(w, &q.download, now) {
                return Ok(false);
            }
            return self
                .sort_album(w, api, r, job, one, st, album, q, ours(q), mates)
                .await;
        }
        let searching = job.grabs.is_none() && job.search.is_some();
        if searching && now - one.since < IMPORT_MS {
            return Ok(false);
        }
        let idle = match one.idle {
            Some(t) => t,
            None => {
                self.edit_one(w, &key, |_, o| o.idle = Some(now))?;
                now
            }
        };
        if now - idle >= self.stuck_ms() {
            if one.heir && mates.is_empty() {
                // The other songs of the download are in the library, and nobody waits for the rest any more.
                let stay = self.clear_beside(w, api, cfg, &r, album, None, one).await?;
                let Some(stay) = stay else {
                    return Ok(false);
                };
                self.edit_one(w, &key, |j, o| {
                    o.stay = Some(stay);
                    (j.switched_on, j.settled) = (false, true);
                })?;
                self.let_go_of(&key);
            }
            self.edit_one(w, &key, |_, o| o.idle = None)?;
            return Ok(self.give_up(r, GAVE_UP.into())?);
        }
        let found = job.grabs.iter().flatten().next().is_some();
        // One that was taken and is gone again failed; it may only not be listed yet.
        if now - idle < if found { LISTED_MS } else { SEARCH_MS } {
            return Ok(false);
        }
        let (n, last) = job.again.unwrap_or((0, one.since));
        let wait = (AGAIN_FIRST_MS << n.min(10)).min(AGAIN_MAX_MS);
        let wait = if found && n == 0 { LISTED_MS } else { wait };
        if leads && now - last >= wait && one.pin.is_some() {
            match api.search_album(album, &job.mbid).await {
                Ok(s) => self.lidarr_again(w, r.id, s)?,
                Err(e) if e.may_be_done() => self.lidarr_again(w, r.id, None)?,
                Err(e) => return Err(e.into()),
            }
            self.same_search(w, &key, mates)?;
        }
        let why = job.why.as_deref().unwrap_or(NOTHING_FOUND);
        Ok(self.note_nothing(r, Some(why))?)
    }

    /// Lidarr did not take a download, mostly because more is in it than on our edition: the song is taken out of it, and
    /// the rest goes with the download.
    #[allow(clippy::too_many_arguments)]
    async fn sort_album(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: MusicRequest,
        job: &Job,
        one: &One,
        st: &AlbumNow,
        album: i64,
        q: &Queued,
        ours: bool,
        mates: &[(MusicRequest, One)],
    ) -> std::result::Result<bool, Stop> {
        let said = |t: &str| {
            let t = format!("{HANGS}: {t}");
            t.trim_end_matches([':', ' '])
                .chars()
                .take(NOTE_MAX)
                .collect::<String>()
        };
        let words = q.stuck.clone().unwrap_or_default();
        let want = |r: &MusicRequest, length_ms: u64| {
            let seat = find_song(&st.songs, &r.mbid, &r.title, length_ms, true)?;
            Some(SongWanted {
                artist: st.artist,
                album,
                title: r.title.clone(),
                artist_name: st.artist_name.clone(),
                slots: vec![SongSlot {
                    release: st.release,
                    track: seat.track,
                    title: seat.title.clone(),
                    length_ms: seat.length_ms,
                    recording: Some(r.mbid.clone()),
                    songs: u32::try_from(st.songs.len()).unwrap_or(u32::MAX),
                    chosen: true,
                    there: false,
                    begun: false,
                }],
            })
        };
        let Some(own) = want(&r, one.length_ms).filter(|_| ours) else {
            return Ok(self.note_nothing(r, Some(&said(&words)))?);
        };
        let files = api.song_files(&q.download).await?;
        if let Some(why) = files.iter().find_map(|f| f.held_up.clone()) {
            return Ok(self.note_nothing(r, Some(&said(&why)))?);
        }
        if files.is_empty() {
            return Ok(self.note_nothing(r, Some(&said(&words)))?);
        }
        // Every song somebody waits for is taken out of it before the rest goes.
        let others = mates.iter().filter_map(|(m, o)| want(m, o.length_ms));
        let (mut took, mut no) = (false, None);
        for (i, want) in std::iter::once(own).chain(others).enumerate() {
            let (f, s) = match choose(&want, &files, &q.name) {
                Ok(x) => x,
                Err(e) => {
                    if i == 0 {
                        no = Some(e);
                    }
                    continue;
                }
            };
            let take = TakeSong {
                artist: want.artist,
                album,
                release: s.release,
                track: s.track,
                download: q.download.clone(),
                path: f.path.clone(),
                quality: f.quality.clone(),
                flags: f.flags,
            };
            if !api.take_song(&take).await? {
                return Ok(self.note_nothing(r, Some(&said(&words)))?);
            }
            took = true;
            tracing::info!(song = %want.title, "took one song out of a download with more");
        }
        if took && let Err(e) = api.turn_down(q.row, false).await {
            tracing::warn!(error = %e, "the rest of a download stays in Lidarr");
        }
        let Some(no) = no else {
            return Ok(self.note_nothing(r, None)?);
        };
        if !took {
            api.turn_down(q.row, true).await?;
        }
        let text = format!("{NOTHING_FOUND} {}", no.text());
        if self.lidarr_song_refused(w, r.id, &text)? <= AT_ONCE {
            let search = api.search_album(album, &job.mbid).await?;
            self.lidarr_searches(w, r.id, search)?;
            self.same_search(w, &r.id.to_string(), mates)?;
        }
        Ok(self.note_nothing(r, Some(&text))?)
    }

    /// The search of one counts for all who wait for the album.
    fn same_search(
        &self,
        w: &LidarrWiring,
        key: &str,
        mates: &[(MusicRequest, One)],
    ) -> Result<()> {
        self.l_edit(w, |s| {
            let Some(j) = s.jobs.get(key).cloned() else {
                return;
            };
            for (m, _) in mates {
                if let Some(x) = s.jobs.get_mut(&m.id.to_string()) {
                    (x.search, x.again) = (j.search, j.again);
                    x.grabs.clone_from(&j.grabs);
                }
            }
        })
    }
}

/// Why a step ends early.
pub(super) enum Stop {
    Lidarr(ArrError),
    Own(EngineError),
}
impl From<ArrError> for Stop {
    fn from(e: ArrError) -> Self {
        Stop::Lidarr(e)
    }
}
impl From<EngineError> for Stop {
    fn from(e: EngineError) -> Self {
        Stop::Own(e)
    }
}
