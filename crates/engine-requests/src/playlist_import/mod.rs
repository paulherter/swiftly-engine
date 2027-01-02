//! A playlist from the export of another service: its songs are looked up in the library, the others keep their place and may
//! be asked for all at once. That request is one line for people; the songs of it go out one after the other in the
//! background, so neither MusicBrainz nor whoever brings the songs is flooded. Everything stands in the database: after a
//! restart it goes on where it was.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::music_requests::{MusicRequestKind, MusicTrackHit};
use engine_domain::playlist_import::{
    AskedSong, GroupState, Held, ImportSlot, MissingSong, OpenSong, PlaylistImport,
    PlaylistImportRepo, SongFinder, SongState, WantedSong,
};
use engine_domain::{EngineError, Id, NewEntry, Playlist, PlaylistMedia, Result};

use crate::Actor;
use crate::music::{MusicRequests, NewMusicRequest};

mod matching;
pub mod parse;

pub use matching::Found;
use matching::Shelf;

/// So many songs of playlists may be on their way at once, as long as they are young: one that is not found for a while does
/// not hold up the others.
const AT_ONCE: u32 = 10;
const YOUNG_MS: i64 = 15 * 60_000;
/// Nothing to do but to wait for room.
const ROOM: Duration = Duration::from_secs(20);
/// A limit, a missing service or a source that does not answer.
const REST: Duration = Duration::from_secs(60);
/// A source that is busy right now.
const SOON: Duration = Duration::from_secs(3);
/// So often a song may meet with an error before it counts as not found.
const TRIES: u8 = 5;
const NAME_MAX: usize = 200;

/// The tracks among these a person may see.
pub type See<'a> = &'a (dyn Fn(Id, &[Id]) -> Result<HashSet<Id>> + Sync);

#[derive(Clone)]
pub struct PlaylistImports {
    repo: Arc<dyn PlaylistImportRepo>,
    music: MusicRequests,
    finder: Option<Arc<dyn SongFinder>>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    wake: Arc<tokio::sync::Notify>,
    turn: Arc<AtomicUsize>,
    /// So many times in a row the source was busy.
    busy: Arc<AtomicUsize>,
    failed: Arc<Mutex<HashMap<Id, u8>>>,
}

/// A track a song could be.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: Id,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: Option<u64>,
}

/// A song a person has to decide about.
#[derive(Debug, Clone)]
pub struct Uncertain {
    /// Its place in the file.
    pub index: usize,
    pub song: WantedSong,
    pub options: Vec<Candidate>,
    /// The first one is worth a suggestion: the artist agrees.
    pub likely: bool,
    /// The playlist that could be added to does not have it yet.
    pub new: bool,
}

/// The file was imported before: this playlist could be added to.
#[derive(Debug, Clone)]
pub struct Before {
    pub playlist: Id,
    pub name: String,
    pub found: usize,
    pub missing: usize,
}

#[derive(Debug, Clone)]
pub struct Preview {
    /// The playlists of the file with their number of songs.
    pub lists: Vec<(String, usize)>,
    pub list: usize,
    pub name: String,
    pub total: usize,
    pub found: usize,
    pub missing: usize,
    pub uncertain: Vec<Uncertain>,
    pub before: Option<Before>,
}

/// What a person decided about an uncertain song; without a word it is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Track(Id),
    Missing,
    /// Not into the playlist at all.
    Out,
}

#[derive(Debug, Clone)]
pub struct NewImport {
    pub text: String,
    pub file: String,
    pub list: usize,
    pub name: String,
    pub picks: HashMap<usize, Pick>,
    /// Add to this playlist instead of making one.
    pub into: Option<Id>,
}

#[derive(Debug, Clone, Copy)]
pub struct Imported {
    pub playlist: Id,
    pub found: u32,
    pub missing: u32,
}

/// What a round of the background work came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Nobody waits for anything.
    Idle,
    Did,
    Wait(Duration),
}

struct Matched {
    shelf: Shelf,
    songs: Vec<WantedSong>,
    found: Vec<Found>,
}

fn bad_file(b: parse::BadFile) -> EngineError {
    EngineError::Refused {
        code: match b {
            parse::BadFile::TooBig => "file_too_big",
            parse::BadFile::TooMany => "too_many_songs",
            parse::BadFile::Unknown => "no_song_list",
        },
        message: match b {
            parse::BadFile::TooBig => "Die Datei ist zu groß.",
            parse::BadFile::TooMany => "Die Liste hat zu viele Songs.",
            parse::BadFile::Unknown => "In dieser Datei steht keine Songliste.",
        }
        .into(),
        retry_after: None,
    }
}

impl PlaylistImports {
    pub fn new(
        repo: Arc<dyn PlaylistImportRepo>,
        music: MusicRequests,
        finder: Option<Arc<dyn SongFinder>>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        PlaylistImports {
            repo,
            music,
            finder,
            clock,
            wake: Arc::default(),
            turn: Arc::default(),
            busy: Arc::default(),
            failed: Arc::default(),
        }
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    // ---- the file ----

    fn matched(&self, owner: Id, songs: Vec<WantedSong>, see: See<'_>) -> Result<Matched> {
        let shelf = Shelf::new(self.repo.library_songs()?);
        let seen = see(owner, &shelf.in_question(&songs, &[]))?;
        let found = songs
            .iter()
            .map(|w| shelf.find(w, None, &|i| seen.contains(&i)))
            .collect();
        Ok(Matched {
            shelf,
            songs,
            found,
        })
    }

    /// The playlist this list was imported into before: most of its songs are known there, or some of them and the file is
    /// called the same.
    fn before(
        &self,
        owner: Id,
        source: &str,
        keys: &[String],
    ) -> Result<Option<(PlaylistImport, Vec<bool>)>> {
        let mut best: Option<(usize, PlaylistImport, Vec<bool>)> = None;
        for i in self.repo.imports(Some(owner))? {
            if i.playlist.is_none() {
                continue;
            }
            let mut known: HashMap<String, usize> = HashMap::new();
            let all = self.repo.import_keys(i.id)?;
            let size = all.len().min(keys.len()).max(1);
            for k in all {
                *known.entry(k).or_default() += 1;
            }
            let new: Vec<bool> = keys
                .iter()
                .map(|k| match known.get_mut(k) {
                    Some(n) if *n > 0 => {
                        *n -= 1;
                        false
                    }
                    _ => true,
                })
                .collect();
            let common = new.iter().filter(|n| !**n).count();
            let needed = if i.source == source {
                size.div_ceil(5)
            } else {
                size * 3 / 5 + 1
            };
            if common >= needed && best.as_ref().is_none_or(|b| common > b.0) {
                best = Some((common, i, new));
            }
        }
        Ok(best.map(|(_, i, new)| (i, new)))
    }

    /// What an import of the file would come to. Changes nothing.
    pub fn preview(
        &self,
        owner: Id,
        text: &str,
        file: &str,
        list: usize,
        see: See<'_>,
    ) -> Result<Preview> {
        let mut lists = parse::read(text, file).map_err(bad_file)?;
        let names = lists
            .iter()
            .map(|l| (l.name.clone(), l.songs.len()))
            .collect();
        if list >= lists.len() {
            return Err(EngineError::invalid("list", "no such playlist in the file"));
        }
        let l = lists.swap_remove(list);
        let m = self.matched(owner, l.songs, see)?;
        let keys: Vec<String> = m.songs.iter().map(matching::key).collect();
        let before = self.before(owner, &source_of(&l.name), &keys)?;
        let new = |i: usize| before.as_ref().is_none_or(|(_, n)| n[i]);
        let count = |f: &dyn Fn(usize, &Found) -> bool| {
            m.found.iter().enumerate().filter(|(i, x)| f(*i, x)).count()
        };
        let sure = |x: &Found| matches!(x, Found::Sure(_));
        let uncertain = m
            .found
            .iter()
            .enumerate()
            .filter_map(|(index, f)| {
                let Found::Unsure(options, likely) = f else {
                    return None;
                };
                let options = options.iter().map(|i| {
                    let s = m.shelf.song(*i);
                    Candidate {
                        id: s.id,
                        title: s.title.clone(),
                        artist: if s.artist.is_empty() {
                            s.album_artist.clone()
                        } else {
                            s.artist.clone()
                        },
                        album: s.album.clone(),
                        duration_ms: s.duration_ms,
                    }
                });
                Some(Uncertain {
                    index,
                    song: m.songs[index].clone(),
                    options: options.collect(),
                    likely: *likely,
                    new: new(index),
                })
            })
            .collect();
        Ok(Preview {
            lists: names,
            list,
            total: m.songs.len(),
            found: count(&|_, x| sure(x)),
            missing: count(&|_, x| *x == Found::No),
            uncertain,
            before: before.as_ref().and_then(|(i, n)| {
                Some(Before {
                    playlist: i.playlist?,
                    name: i.name.clone(),
                    found: count(&|at, x| n[at] && sure(x)),
                    missing: count(&|at, x| n[at] && *x == Found::No),
                })
            }),
            name: l.name,
        })
    }

    /// Makes the playlist, or adds to the one the file was imported into before.
    pub fn import(&self, owner: Id, n: NewImport, see: See<'_>) -> Result<Imported> {
        let name = n.name.trim();
        if n.into.is_none() && (name.is_empty() || name.chars().count() > NAME_MAX) {
            return Err(EngineError::invalid("name", "1 to 200 characters"));
        }
        let mut lists = parse::read(&n.text, &n.file).map_err(bad_file)?;
        if n.list >= lists.len() {
            return Err(EngineError::invalid("list", "no such playlist in the file"));
        }
        let l = lists.swap_remove(n.list);
        let m = self.matched(owner, l.songs, see)?;
        let mut slots = Vec::with_capacity(m.songs.len());
        for (i, (song, found)) in m.songs.into_iter().zip(&m.found).enumerate() {
            let track = match (found, n.picks.get(&i)) {
                (Found::Sure(t), _) => Some(*t),
                (Found::Unsure(..), Some(Pick::Out)) => continue,
                // Only what was offered: an id of something else is no choice.
                (Found::Unsure(o, _), Some(Pick::Track(id))) => {
                    o.iter().copied().find(|t| m.shelf.song(*t).id == *id)
                }
                _ => None,
            };
            slots.push(ImportSlot {
                key: matching::key(&song),
                song,
                entry: track.map(|t| {
                    let s = m.shelf.song(t);
                    NewEntry {
                        item: s.id,
                        content_key: s.content_key.clone(),
                    }
                }),
            });
        }
        let now = self.now();
        if let Some(playlist) = n.into {
            let i = self.own(owner, playlist)?;
            let (found, missing) = self.repo.extend_import(i.id, slots, now)?;
            return Ok(Imported {
                playlist,
                found,
                missing,
            });
        }
        let found = slots.iter().filter(|s| s.entry.is_some()).count();
        let out = Imported {
            playlist: Id::from_bytes(rand::random()),
            found: u32::try_from(found).unwrap_or(u32::MAX),
            missing: u32::try_from(slots.len() - found).unwrap_or(u32::MAX),
        };
        let list = Playlist {
            id: out.playlist,
            owner,
            name: name.to_owned(),
            media: PlaylistMedia::Audio,
            created_at: now,
            updated_at: now,
            entry_count: out.found,
            rule: None,
        };
        self.repo.create_import(
            list,
            Id::from_bytes(rand::random()),
            &source_of(&l.name),
            slots,
        )?;
        Ok(out)
    }

    // ---- what is missing ----

    /// The import behind a playlist of this person.
    fn own(&self, owner: Id, playlist: Id) -> Result<PlaylistImport> {
        self.repo
            .import_of(playlist)?
            .filter(|i| i.owner == owner)
            .ok_or(EngineError::NotFound)
    }

    /// The songs of the playlist that are not there. `None`: it came from no file.
    /// Whether songs of this playlist came from a file.
    pub fn imported(&self, owner: Id, playlist: Id) -> Result<bool> {
        match self.own(owner, playlist) {
            Ok(_) => Ok(true),
            Err(EngineError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn missing(
        &self,
        owner: Id,
        playlist: Id,
    ) -> Result<Option<(PlaylistImport, Vec<MissingSong>)>> {
        match self.own(owner, playlist) {
            Ok(i) => {
                let l = self.repo.missing_songs(i.id)?;
                Ok(Some((i, l)))
            }
            Err(EngineError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn drop_missing(&self, owner: Id, playlist: Id, songs: &[Id]) -> Result<u32> {
        self.own(owner, playlist)?;
        self.repo.drop_missing(playlist, songs)
    }

    /// May this person ask for the missing songs now?
    pub fn may_ask(&self, a: &Actor) -> bool {
        self.finder.is_some() && !self.music.only_albums() && self.music.may_ask(a).unwrap_or(false)
    }

    /// Asks for all missing songs of the playlist.
    pub fn ask(&self, a: &Actor, playlist: Id) -> Result<PlaylistImport> {
        let i = self.own(a.id, playlist)?;
        if !self.may_ask(a) {
            return Err(EngineError::Forbidden);
        }
        // Whoever needs a yes needs one for every song nobody said yes to: what was approved goes on, and
        // what is added to it later waits.
        let by = self.music.rights(a)?.auto_approves().then_some(a.id);
        let n = self.repo.ask_missing(i.id, by, self.now())?;
        let i = self.repo.import(i.id)?.ok_or(EngineError::NotFound)?;
        if n > 0 && i.group == GroupState::Pending {
            self.music.announce(i.id);
        }
        self.wake.notify_one();
        Ok(i)
    }

    // ---- the request as one line ----

    /// The playlists somebody asked for: the own ones, or everybody's for who may see all requests.
    pub fn groups(&self, a: &Actor) -> Result<Vec<PlaylistImport>> {
        let owner = (!self.music.rights(a)?.view_all()).then_some(a.id);
        let mut l = self.repo.imports(owner)?;
        l.retain(|i| i.group != GroupState::None);
        Ok(l)
    }

    pub fn group(&self, a: &Actor, id: Id) -> Result<PlaylistImport> {
        let all = self.music.rights(a)?.view_all();
        self.repo
            .import(id)?
            .filter(|i| i.group != GroupState::None && (all || i.owner == a.id))
            .ok_or(EngineError::NotFound)
    }

    /// Its songs that are not there.
    pub fn group_songs(&self, a: &Actor, id: Id) -> Result<Vec<MissingSong>> {
        self.group(a, id)?;
        self.repo.missing_songs(id)
    }

    /// `(may decide, may take it back)`
    pub fn may(&self, a: &Actor, i: &PlaylistImport) -> (bool, bool) {
        let manage = self.music.rights(a).is_ok_and(|r| r.manage());
        (manage, manage || i.owner == a.id)
    }

    fn decide(&self, a: &Actor, id: Id) -> Result<PlaylistImport> {
        let i = self.group(a, id)?;
        if !self.may(a, &i).0 {
            return Err(EngineError::Forbidden);
        }
        if i.group != GroupState::Pending {
            return Err(EngineError::invalid("state", "already decided"));
        }
        Ok(i)
    }

    /// `seen`: the `asked_at` of what the one who decides had before them.
    pub fn approve(&self, a: &Actor, id: Id, seen: Option<i64>) -> Result<PlaylistImport> {
        self.decide(a, id)?;
        self.repo.approve_group(id, a.id, seen)?;
        self.music.announce(id);
        self.wake.notify_one();
        self.group(a, id)
    }

    pub fn decline(&self, a: &Actor, id: Id) -> Result<PlaylistImport> {
        self.decide(a, id)?;
        self.repo.stop_group(id, GroupState::Declined)?;
        self.music.announce(id);
        self.group(a, id)
    }

    /// Takes the whole request back: what waits is not sent, what is on its way is stopped. Songs that came stay.
    pub async fn cancel(&self, a: &Actor, id: Id) -> Result<()> {
        let i = self.group(a, id)?;
        if !self.may(a, &i).1 {
            return Err(EngineError::Forbidden);
        }
        for r in self.repo.stop_group(id, GroupState::None)? {
            // One that was decided or came in this moment stays; the others go on.
            if let Err(e) = self.music.delete_and_stop(a, r).await {
                tracing::debug!(error = %e, "a request of a playlist could not be taken back");
            }
        }
        Ok(())
    }

    // ---- in the background ----

    /// Until somebody asks for the songs of a playlist.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    /// Looks whether missing songs came into the library, however they did. Answers how many took their place.
    pub fn take_in(&self, see: See<'_>) -> Result<u32> {
        let open = self.repo.open_songs()?;
        if open.is_empty() {
            return Ok(0);
        }
        self.place(&open, see)
    }

    /// A song that came another way is not wanted from the service any more.
    pub async fn let_go(&self) -> Result<()> {
        for (owner, request) in self.repo.needless_requests()? {
            if let Some(a) = self.actor(owner)?
                && let Err(e) = self.music.delete_and_stop(&a, request).await
            {
                tracing::debug!(error = %e, "a request nobody needs any more could not be taken back");
            }
        }
        Ok(())
    }

    fn place(&self, open: &[OpenSong], see: See<'_>) -> Result<u32> {
        let shelf = Shelf::new(self.repo.library_songs()?);
        let mut owners: HashMap<Id, Vec<&OpenSong>> = HashMap::new();
        for o in open {
            owners.entry(o.owner).or_default().push(o);
        }
        let mut came = Vec::new();
        for (owner, songs) in owners {
            let wanted: Vec<WantedSong> = songs.iter().map(|s| s.song.clone()).collect();
            let numbers: Vec<&str> = songs
                .iter()
                .filter_map(|s| s.recording.as_deref())
                .collect();
            let seen = see(owner, &shelf.in_question(&wanted, &numbers))?;
            for s in songs {
                let f = shelf.find(&s.song, s.recording.as_deref(), &|i| seen.contains(&i));
                if let Found::Sure(t) = f {
                    let t = shelf.song(t);
                    let e = NewEntry {
                        item: t.id,
                        content_key: t.content_key.clone(),
                    };
                    came.push((s.id, e));
                }
            }
        }
        if came.is_empty() {
            return Ok(0);
        }
        self.repo.songs_arrived(came, self.now())
    }

    /// Asks for the next song, if there is one and there is room.
    pub async fn step(&self, see: See<'_>) -> Result<Step> {
        self.repo.tidy_imports()?;
        let next = self.repo.next_songs()?;
        let (Some(finder), false) = (&self.finder, next.is_empty()) else {
            return Ok(Step::Idle);
        };
        if self.repo.young_requests(self.now() - YOUNG_MS)? >= AT_ONCE {
            return Ok(Step::Wait(ROOM));
        }
        // Playlists take turns: a small one does not wait for the thousands of another.
        let from = self.turn.fetch_add(1, Ordering::Relaxed) % next.len();
        for s in next[from..].iter().chain(&next[..from]) {
            let Some(i) = self.repo.import(s.import)? else {
                continue;
            };
            let Some(a) = self.actor(s.owner)?.filter(|a| self.may_ask(a)) else {
                self.hold(&i, Some(Held::Service))?;
                continue;
            };
            let recording = match &s.recording {
                Some(r) => r.clone(),
                None => match self.look_up(&**finder, s).await {
                    Ok(Some(r)) => {
                        let found = AskedSong {
                            recording: Some(r.clone()),
                            ..AskedSong::default()
                        };
                        self.write(s.id, SongState::Waiting, found)?;
                        r
                    }
                    Ok(None) => {
                        self.write(s.id, SongState::Unknown, AskedSong::default())?;
                        return Ok(Step::Did);
                    }
                    Err(e) => {
                        tracing::debug!(error = %e, "a song of a playlist could not be looked up");
                        return Ok(Step::Wait(self.pause(&e)));
                    }
                },
            };
            if self.music.have_track(&recording) {
                let known = OpenSong {
                    recording: Some(recording.clone()),
                    ..s.clone()
                };
                if self.place(&[known], see)? > 0 {
                    return Ok(Step::Did);
                }
            }
            if let Some(old) = s.request {
                self.music.forget_failed(old)?;
            }
            let n = NewMusicRequest {
                kind: MusicRequestKind::Track,
                mbid: recording.clone(),
                title: s.song.title.clone(),
                artist: Some(s.song.artist.clone()),
            };
            let (r, own) = match self.music.make(&a, n, i.approved_by) {
                Ok(made) => made,
                Err(EngineError::Refused { .. }) => {
                    self.hold(&i, Some(Held::Limit))?;
                    continue;
                }
                Err(EngineError::Forbidden | EngineError::NotFound) => {
                    self.hold(&i, Some(Held::Service))?;
                    continue;
                }
                Err(EngineError::Invalid { .. }) => {
                    self.write(s.id, SongState::Unknown, AskedSong::default())?;
                    return Ok(Step::Did);
                }
                Err(e) => return Err(e),
            };
            let asked = AskedSong {
                recording: Some(recording),
                request: Some(r.id),
                own,
            };
            if !self.write(s.id, SongState::Asked, asked)? {
                // Somebody stopped it in this moment.
                if own {
                    self.music.delete(&a, r.id)?;
                }
                return Ok(Step::Did);
            }
            self.hold(&i, None)?;
            if own {
                self.music.announce(r.id);
            }
            return Ok(Step::Did);
        }
        Ok(Step::Wait(REST))
    }

    /// MusicBrainz often turns searches away for a second or two: again soon, and ever later while it goes on.
    fn pause(&self, e: &EngineError) -> Duration {
        let EngineError::Busy { retry_after } = e else {
            return REST;
        };
        let times = self.busy.fetch_add(1, Ordering::Relaxed).min(4);
        (*retry_after).max(SOON * 2u32.pow(times as u32)).min(REST)
    }

    fn actor(&self, user: Id) -> Result<Option<Actor>> {
        let u = self.music.user(user)?.filter(|u| !u.policy.is_disabled);
        Ok(u.map(|u| Actor {
            id: u.id,
            admin: u.policy.is_administrator,
        }))
    }

    fn hold(&self, i: &PlaylistImport, held: Option<Held>) -> Result<()> {
        if i.held == held {
            return Ok(());
        }
        self.repo.set_held(i.id, held)
    }

    /// `false`: the song does not wait any more.
    fn write(&self, song: Id, state: SongState, asked: AskedSong) -> Result<bool> {
        self.failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&song);
        match self.repo.song_asked(song, state, asked) {
            Ok(()) => Ok(true),
            Err(EngineError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The recording of a song at MusicBrainz. `None`: nobody knows it, or it is not sure which one it is.
    async fn look_up(&self, finder: &dyn SongFinder, s: &OpenSong) -> Result<Option<String>> {
        let w = &s.song;
        let asked = async {
            if let Some(code) = &w.isrc {
                let hits = finder.by_isrc(code).await?;
                // The code stands for the song, however it is written there.
                let named = best(w, &hits).or_else(|| hits.first().map(|h| h.mbid.clone()));
                if named.is_some() {
                    return Ok(named);
                }
            }
            let Some(artist) = w.artists.first().filter(|_| !w.title.is_empty()) else {
                return Ok(None);
            };
            let title = crate::song::without_guests(&w.title);
            Ok(best(w, &finder.by_name(artist, title.trim()).await?))
        };
        match asked.await {
            Err(e) => {
                let mut failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
                // Too fast says nothing about the song.
                if !matches!(e, EngineError::Busy { .. }) {
                    let n = failed.entry(s.id).or_default();
                    *n += 1;
                    if *n >= TRIES {
                        return Ok(None);
                    }
                }
                Err(e)
            }
            ok => {
                self.busy.store(0, Ordering::Relaxed);
                ok
            }
        }
    }
}

/// What a list is called, to know it again.
fn source_of(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The hit that is the song for sure: the closest one, and of equals one that came out on a release.
fn best(w: &WantedSong, hits: &[MusicTrackHit]) -> Option<String> {
    let fits = hits.iter().enumerate().filter_map(|(i, h)| {
        let album = h.album_title.as_deref().unwrap_or_default();
        let n = matching::same_song(
            w,
            &h.title,
            h.artist.as_deref().unwrap_or_default(),
            album,
            h.duration_ms,
        )?;
        Some((h.album_mbid.is_none(), n, i, h))
    });
    fits.min_by_key(|f| (f.0, f.1, f.2))
        .map(|f| f.3.mbid.clone())
}
