//! Who asks for one song gets it, also when the file that comes is of the album or of a sampler. Lidarr turns such a file down
//! ("not an upgrade", "has missing tracks") and waits for somebody to sort it; here the engine does that. It takes a file only
//! when artist, title and length are right (`crate::song`), only for a song that has no file, and never in the place of one.
//! What does not fit is taken away again, the search goes on, and the request says why.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_domain::music_requests::{MusicRequest, MusicRequestKind, SongThere};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, Id, Result};

use super::MusicRequests;
use super::lidarr::{LidarrWiring, below};
use super::stuck::NOTHING_FOUND;
use crate::arr::ArrError;
use crate::lidarr::{LidarrApi, Queued, TakeSong};
use crate::song::{SongFile, SongWanted, choose, is_other_version, is_title_song, place};

/// The recordings that came for a single, by its release group. The library shows such a song on the album its file names.
const SONGS_KEY: &str = "music_requests.songs";
pub(super) type Songs = BTreeMap<String, Vec<String>>;

/// Behind "nothing found": Lidarr has a file for the song now and looks for no other one.
pub(super) const TOOK_ANOTHER: &str = "Lidarr hat eine andere Fassung einsortiert.";

/// So often in a row the search goes on at once after a file that was not the song. Then it takes its time (`stuck`).
const AT_ONCE: u32 = 5;
/// A download that waits for somebody is looked at so often.
const LOOK_MS: i64 = 600_000;

/// A single whose files Lidarr has: the one in the place of the song, and the song that is wanted.
#[derive(Clone)]
pub(super) struct Single {
    files: Vec<String>,
    song: String,
    want: SongWanted,
}

/// What became of a download Lidarr did not take.
pub(super) enum Sorted {
    /// It was looked at just now, or nobody can tell at the moment.
    Later,
    /// The song has its file.
    Taken,
    /// The song is in the library already; the request is done.
    Done,
    /// It is not the song: gone, and the search goes on. What the request says.
    Refused(String),
    /// It stays there until somebody sorts it. Why.
    Waits(String),
}

impl MusicRequests {
    fn songs(&self) -> Songs {
        let mut kept = self.songs.lock().unwrap_or_else(|e| e.into_inner());
        kept.get_or_insert_with(|| {
            let v = self.c.settings.get(SONGS_KEY).ok().flatten();
            v.and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default()
        })
        .clone()
    }

    fn note_song(&self, single: &str, recordings: Vec<String>) -> Result<()> {
        let mut all = self.songs();
        if recordings.is_empty() || all.get(&single.to_ascii_lowercase()) == Some(&recordings) {
            return Ok(());
        }
        all.insert(single.to_ascii_lowercase(), recordings);
        let v = serde_json::to_value(&all).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(SONGS_KEY, v, self.now())?;
        *self.songs.lock().unwrap_or_else(|e| e.into_inner()) = Some(all);
        Ok(())
    }

    /// The recordings that came for this single and are still there.
    fn song_of_single(&self, single: &str) -> Vec<String> {
        let mut l = self
            .songs()
            .remove(&single.to_ascii_lowercase())
            .unwrap_or_default();
        l.retain(|r| self.have_track(r));
        l
    }

    /// The song of this single came once and is in the library, on whatever album.
    pub(super) fn single_is_here(&self, single: &str) -> bool {
        !self.song_of_single(single).is_empty()
    }

    /// The album the song of a single is on in the library.
    pub(super) fn single_item(&self, single: &str) -> Option<Id> {
        let l = self.song_of_single(single);
        let avail = self.avail.as_ref().filter(|_| !l.is_empty())?;
        avail.song_album(&l).ok().flatten()
    }

    /// Lidarr itself puts a live version or a remix in the place of the song. That is not what was asked for: the request is not
    /// done with it. The file stays: nothing here takes one out of the library. `None`: Lidarr could not be asked.
    pub(super) async fn other_version_came(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: &MusicRequest,
    ) -> Result<Option<bool>> {
        let Some(api) = api else {
            return Ok(None);
        };
        let known = |files: &[String]| {
            let all = w.singles.lock().unwrap_or_else(|e| e.into_inner());
            all.get(&r.id).filter(|k| k.files == files).cloned()
        };
        let look = async {
            let Some(p) = api.album_progress(&r.mbid).await? else {
                return Ok(None);
            };
            let files = api.album_files(p.id).await?;
            // The same files as last time: which song is wanted takes many questions, and it did not change.
            if let Some(k) = known(&files) {
                return Ok(Some(k));
            }
            if files.len() == 1 && api.song_there(p.id).await?.is_none() {
                return Ok(None);
            }
            let Some(want) = api.song_wanted(p.id).await? else {
                return Ok(None);
            };
            let song = match &files[..] {
                [one] => Some(one.clone()),
                // Beside a B side: the file in the place of the song.
                _ => match want.slots.iter().find(|s| s.there) {
                    Some(s) => api.song_at(s.release, s.track).await?.map(|(f, _)| f),
                    None => None,
                },
            };
            Ok::<_, ArrError>(song.map(|song| Single { files, song, want }))
        };
        let single = match look.await {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(Some(false)),
            Err(e) => {
                self.sync_failed(w, &e);
                return Ok(None);
            }
        };
        let other = self.file_is_other(w, &single.want, &single.song)?;
        let mut all = w.singles.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(r.id, single);
        Ok(Some(other))
    }

    /// The one file the library has under the number of this single says itself that it is another version. Without Lidarr
    /// nobody knows more, so that is a reason to ask it, no judgement.
    pub(super) fn may_be_other(&self, w: &LidarrWiring, r: &MusicRequest) -> Result<bool> {
        let files = w.avail.album_files(&r.mbid)?;
        let [file] = &files[..] else {
            return Ok(false);
        };
        if self.live_config(w).is_err() {
            return Ok(false);
        }
        let there = Self::songs_like(w, &r.title)
            .into_iter()
            .find(|t| t.path == *file);
        let (title, album, artist) =
            there.map_or_else(Default::default, |t| (t.title, t.album, t.artist));
        let want = SongWanted {
            artist: 0,
            album: 0,
            title: r.title.clone(),
            artist_name: r.artist.clone().unwrap_or(artist),
            slots: Vec::new(),
        };
        let file = SongFile {
            path: file.to_string_lossy().into_owned(),
            title,
            album,
            ..SongFile::default()
        };
        Ok(is_other_version(&want, &file))
    }

    /// This file of Lidarr's is another version of the song.
    fn file_is_other(&self, w: &LidarrWiring, want: &SongWanted, file: &str) -> Result<bool> {
        let Ok((cfg, _)) = self.live_config(w) else {
            return Ok(false);
        };
        let ours = w.avail.files_ending(&[below(&cfg.root_folder, file)])?;
        let ours = ours.and_then(|l| l.into_iter().next());
        // What the library read in the file says more than its name.
        let there = ours.and_then(|p| {
            let mut l = Self::songs_like(w, &want.title).into_iter();
            l.find(|t| t.path == p)
        });
        let file = SongFile {
            path: file.to_owned(),
            title: there.as_ref().map(|t| t.title.clone()).unwrap_or_default(),
            album: there.map(|t| t.album).unwrap_or_default(),
            ..SongFile::default()
        };
        Ok(is_other_version(want, &file))
    }

    /// Notes that this file is the song of the single. `false`: the library has not read it yet.
    pub(super) fn song_came(
        &self,
        w: &LidarrWiring,
        r: &MusicRequest,
        file: &Path,
        recording: &str,
    ) -> Result<bool> {
        let done = w
            .avail
            .link_song(file, &r.mbid, &r.title, recording, self.now())?;
        let Some(ids) = done else {
            return Ok(false);
        };
        self.note_song(&r.mbid, ids)?;
        Ok(true)
    }

    pub(super) fn sort_due(w: &LidarrWiring, download: &str, now: i64) -> bool {
        let mut all = w.sorted.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| now - *t < LOOK_MS);
        if all.contains_key(download) {
            return false;
        }
        all.insert(download.to_owned(), now);
        true
    }

    /// Looks at the download `q` of an album request that Lidarr did not take.
    pub(super) async fn sort_song(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: &MusicRequest,
        q: &Queued,
        queue: &[Queued],
    ) -> Result<Sorted> {
        if !Self::sort_due(w, &q.download, self.now()) {
            return Ok(Sorted::Later);
        }
        let done = self.sort_one(w, api, r, q, queue).await?;
        match done {
            Ok(s) => Ok(s),
            Err(e) => {
                tracing::warn!(error = %e, "looking at a download Lidarr did not take failed");
                Ok(Sorted::Later)
            }
        }
    }

    async fn sort_one(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: &MusicRequest,
        q: &Queued,
        queue: &[Queued],
    ) -> Result<std::result::Result<Sorted, ArrError>> {
        macro_rules! ask {
            ($e:expr) => {
                match $e.await {
                    Ok(v) => v,
                    Err(e) => return Ok(Err(e)),
                }
            };
        }
        let said = || q.stuck.clone().unwrap_or_default();
        // An album has to come as an album.
        let Some(want) = ask!(api.song_wanted(q.album)) else {
            return Ok(Ok(Sorted::Waits(said())));
        };
        // Only what was loaded for this request may go: another album may need it too, and what the owner loads is theirs.
        let ours = !q.download.is_empty()
            && self.lidarr_ours(r.id, &q.download)?
            && queue
                .iter()
                .all(|o| o.download != q.download || o.album == q.album);
        if let Some((file, recording)) = ask!(self.song_held(w, api, &want)) {
            if !self.song_came(w, r, &file, &recording)? {
                return Ok(Ok(Sorted::Later));
            }
            if ours && let Err(e) = api.turn_down(q.row, false).await {
                tracing::warn!(error = %e, "a download nobody needs stays in Lidarr");
            }
            return Ok(Ok(if self.song_done(r)? {
                // Lidarr has no file for the single and would go on looking for one.
                self.lidarr_stop(r);
                Sorted::Done
            } else {
                Sorted::Later
            }));
        }
        // Its place is taken, and nothing gets a second file or another one.
        if let Some(s) = want.slots.iter().find(|s| s.there) {
            let Some((file, _)) = ask!(api.song_at(s.release, s.track)) else {
                return Ok(Ok(Sorted::Waits(said())));
            };
            if self.file_is_other(w, &want, &file)? {
                return Ok(Ok(Sorted::Waits(TOOK_ANOTHER.into())));
            }
            self.lidarr_song_place(w, r.id, (s.release, s.track))?;
            self.lidarr_song_taken(w, r.id)?;
            return Ok(Ok(Sorted::Taken));
        }
        let files = ask!(api.song_files(&q.download));
        if let Some(why) = files.iter().find_map(|f| f.held_up.clone()) {
            return Ok(Ok(Sorted::Waits(why)));
        }
        if files.is_empty() {
            return Ok(Ok(Sorted::Waits(said())));
        }
        let no = match choose(&want, &files, &q.name) {
            Ok((f, s)) => {
                let take = TakeSong {
                    artist: want.artist,
                    album: want.album,
                    release: s.release,
                    track: s.track,
                    download: q.download.clone(),
                    path: f.path.clone(),
                    quality: f.quality.clone(),
                    flags: f.flags,
                };
                // Before the call: it may break off, or Lidarr be slower than we wait.
                self.lidarr_song_place(w, r.id, (s.release, s.track))?;
                if ask!(api.take_song(&take)) {
                    self.lidarr_song_taken(w, r.id)?;
                    tracing::info!(song = %r.title, "took a file Lidarr had turned down for the song it is");
                    return Ok(Ok(Sorted::Taken));
                }
                return Ok(Ok(Sorted::Waits(said())));
            }
            Err(no) => no,
        };
        if !ours {
            return Ok(Ok(Sorted::Waits(no.text().into())));
        }
        ask!(api.turn_down(q.row, true));
        let text = format!("{NOTHING_FOUND} {}", no.text());
        let turned = self.lidarr_song_refused(w, r.id, &text)?;
        if turned <= AT_ONCE {
            match api.search_album(q.album, &r.mbid).await {
                Ok(search) => self.lidarr_searches(w, r.id, search)?,
                Err(e) => tracing::warn!(error = %e, "searching on for a song failed"),
            }
        }
        Ok(Ok(Sorted::Refused(text)))
    }

    /// Songs of the library whose title begins like this one.
    pub(super) fn songs_like(w: &LidarrWiring, title: &str) -> Vec<SongThere> {
        let rest = title.trim_start_matches(|c: char| !c.is_alphanumeric());
        let run = |f: fn(char) -> bool| rest.chars().take_while(|c| f(*c)).collect::<String>();
        let plain = run(|c| c.is_ascii_alphanumeric());
        // The database knows upper and lower case only of plain letters.
        let mut words = vec![plain];
        if words[0].is_empty() {
            let low = run(char::is_alphanumeric).to_lowercase();
            let mut c = low.chars();
            let Some(first) = c.next() else {
                return Vec::new();
            };
            words = vec![
                first.to_uppercase().chain(c).collect(),
                low.to_uppercase(),
                low,
            ];
            words.dedup();
        }
        words
            .iter()
            .flat_map(|x| w.avail.songs_from(x).unwrap_or_default())
            .collect()
    }

    /// A song of this name is in the library, on whatever album. Whether it is the one is looked at before anything is searched.
    pub(super) fn song_may_be_here(&self, w: &LidarrWiring, r: &MusicRequest) -> bool {
        Self::songs_like(w, &r.title)
            .iter()
            .any(|t| is_title_song(&t.title, &r.title, 0))
    }

    /// The first look at a request whose song may be here: then it is done and nothing is loaded; else the search begins.
    pub(super) async fn look_first(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: &MusicRequest,
        album: i64,
        since: i64,
    ) -> Result<bool> {
        // Lidarr may still be reading what is on the single.
        let late = self.now() - since >= LOOK_MS;
        let mut full = false;
        let held = match api.song_wanted(album).await {
            Ok(Some(want)) if want.slots.is_empty() && !late => return Ok(false),
            Ok(Some(want)) => {
                full = want.slots.iter().any(|s| s.there);
                self.song_held(w, api, &want).await
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        match held {
            Ok(Some((file, recording))) => {
                if self.song_came(w, r, &file, &recording)? {
                    let done = self.song_done(r)?;
                    if done {
                        self.lidarr_stop(r);
                    }
                    return Ok(done);
                }
                if !late {
                    return Ok(false);
                }
            }
            // Lidarr has a file for it, and the library has yet to read it.
            Ok(None) if full && !late => return Ok(false),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "looking whether a song is here already failed");
                if !late {
                    return Ok(false);
                }
            }
        }
        match api.search_album(album, &r.mbid).await {
            Ok(search) => self.lidarr_looked(w, r.id, search)?,
            Err(e) => {
                tracing::warn!(error = %e, "searching for a song failed");
                if e.may_be_done() {
                    self.lidarr_looked(w, r.id, None)?;
                }
            }
        }
        Ok(false)
    }

    /// The file of the song, when Lidarr or the library has it already, and its recording.
    async fn song_held(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        want: &SongWanted,
    ) -> std::result::Result<Option<(PathBuf, String)>, ArrError> {
        let recording = want.slots.iter().find_map(|s| s.recording.clone());
        let Some(recording) = recording else {
            return Ok(None);
        };
        let Ok((cfg, _)) = self.live_config(w) else {
            return Ok(None);
        };
        for f in api.songs_held(want.artist).await? {
            let f = SongFile {
                artist: want.artist_name.clone(),
                ..f
            };
            if place(want, &f, "").is_ok() {
                let tail = [below(&cfg.root_folder, &f.path)];
                // `None`: the library does not have it, so nobody here can hear it.
                if let Ok(Some(l)) = w.avail.files_ending(&tail)
                    && let Some(one) = l.into_iter().next()
                {
                    return Ok(Some((one, recording)));
                }
            }
        }
        Ok(Self::songs_like(w, &want.title)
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
                place(want, &f, "").is_ok()
            })
            .map(|t| (t.path, recording)))
    }

    /// The song is in the library: the request is over.
    fn song_done(&self, r: &MusicRequest) -> Result<bool> {
        debug_assert_eq!(r.kind, MusicRequestKind::Album);
        let mut r = self.c.repo.get(r.id)?;
        if r.state != RequestState::Processing {
            return Ok(false);
        }
        self.step(&mut r, &RequestEvent::Library(Have::All))?;
        r.error = None;
        let done = self.c.repo.update_if_state(&r, RequestState::Processing)?;
        if done {
            self.emit(r.id);
        }
        Ok(done)
    }
}
