//! One song through Lidarr, which only loads whole editions. The Lidarr here follows the rules of the real one where they
//! matter (read from its public source, `develop`, January 2027): it takes a download only for the edition it goes by, unless
//! any is right; then it goes by the one that came; a refresh keeps the edition that is on while it still exists.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    AlbumFut, CatalogAnswer, MusicAlbumInfo, MusicAvailabilityRepo, MusicRequestKind, OutSong,
    SongPlace,
};
use engine_domain::requests::RequestState;
use engine_domain::{
    Confidence, DirRef, FileKind, FileUpsert, Id, ItemKind, ItemRepo, ItemUpsert, ParentRef,
};
use engine_requests::arr::{ArrError, ArrStatus, Fut, Home, Lying, Named, RootFolder};
use engine_requests::lidarr::{
    AddAlbum, AddArtist, AlbumFile, AlbumNow, AlbumSent, AlbumStop, ArtistSent, ArtistStop,
    LidarrProgress, Opening, Opens, Pinned, Queued, SongOn, SongPast, SongPin, TakeSong,
};
use engine_requests::song::SongFile;
use engine_requests::{ImportTrigger, LidarrApi, LidarrClient, LidarrConnector, NewMusicRequest};
use serde_json::{Value, json};
use swiftly_net::{Method, MockTransport, Url};

use crate::lidarr::{Rig, connect, later, rig_on, said, state, user};

const MIN: i64 = 60_000;
const ARTIST: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";

fn rec(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
fn group(n: i64) -> String {
    format!("11111111-0000-4000-8000-{n:012}")
}
fn release(n: i64) -> String {
    format!("22222222-0000-4000-8000-{n:012}")
}

#[derive(Clone)]
struct Edition {
    id: i64,
    /// Recordings; the title is `Song <n>`, the length `200 + n` seconds.
    songs: Vec<u32>,
}

#[derive(Clone)]
struct File {
    id: i64,
    path: String,
    size: u64,
    songs: Vec<u32>,
    from: Option<String>,
}

#[derive(Clone)]
struct Album {
    id: i64,
    there: bool,
    watched: bool,
    any: bool,
    on: i64,
    editions: Vec<Edition>,
    files: Vec<File>,
}

impl Album {
    fn edition(&self, id: i64) -> &Edition {
        self.editions.iter().find(|e| e.id == id).unwrap()
    }
}

#[derive(Clone)]
struct Load {
    id: String,
    album: i64,
    edition: Edition,
    stuck: bool,
}

/// A folder of this test alone.
struct Disk(PathBuf);

impl Disk {
    fn new() -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let at = std::env::temp_dir().join(format!("swiftly-alone-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        Self(at.canonicalize().unwrap())
    }
    /// What Lidarr calls `/music/…`.
    fn at(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches("/music/"))
    }
    fn write(&self, path: &str) {
        let at = self.at(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, [0; 10]).unwrap();
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Meanwhile = Box<dyn FnOnce(&mut World) + Send>;

#[derive(Default)]
struct World {
    albums: Vec<Album>,
    /// What the next searches find: the id of the download and the songs in it. Empty: nothing.
    offers: Vec<(String, Edition)>,
    queue: Vec<Load>,
    searches: Vec<(i64, Vec<String>)>,
    /// Lidarr's own new grabs.
    by_itself: Vec<String>,
    next_file: i64,
    dropped: Vec<i64>,
    turned: Vec<String>,
    /// Calls in order.
    log: Vec<String>,
    /// Every file a song had, and the download it came from.
    past: Vec<(u32, Option<String>)>,
    /// Lidarr's last event.
    event: i64,
    /// Happens in Lidarr after the album was switched off (`true`), or while its history is read.
    meanwhile: Option<(bool, Meanwhile)>,
    /// The artists beside this one, and the real folder behind `/music`.
    homes: Vec<Home>,
    /// What lies in the folder of the album there.
    lying: Option<Vec<Lying>>,
    disk: Option<Disk>,
    no_drop: bool,
    drop_fails: bool,
}

impl World {
    fn album(&mut self, id: i64) -> &mut Album {
        self.albums.iter_mut().find(|a| a.id == id).unwrap()
    }

    fn put(&mut self, album: i64, songs: &[u32], from: Option<&str>) -> i64 {
        self.next_file += 1;
        let id = self.next_file;
        let path = format!(
            "/music/Radiohead/Album {album}/{:02} Song {}.flac",
            songs[0], songs[0]
        );
        if let Some(d) = &self.disk {
            d.write(&path);
        }
        // One song has one file: a new one takes the place of the old.
        let a = self.album(album);
        let old: Vec<u32> = a
            .files
            .iter()
            .filter(|f| f.path == path)
            .flat_map(|f| f.songs.clone())
            .collect();
        a.files.retain(|f| f.path != path);
        a.files.push(File {
            id,
            path,
            size: 10,
            songs: songs.to_vec(),
            from: from.map(str::to_owned),
        });
        self.past.extend(old.iter().map(|n| (*n, None)));
        if from.is_some() {
            let new = songs.iter().map(|n| (*n, from.map(str::to_owned)));
            self.past.extend(new);
        }
        id
    }

    /// Lidarr looks at its finished downloads.
    fn import(&mut self) {
        for l in std::mem::take(&mut self.queue) {
            let a = self.album(l.album);
            let same = a.on == l.edition.id || a.any;
            let known = a.editions.iter().any(|e| e.id == l.edition.id);
            if l.stuck || !same || !known {
                self.queue.push(Load { stuck: true, ..l });
                continue;
            }
            a.on = l.edition.id;
            for s in &l.edition.songs {
                self.put(l.album, &[*s], Some(&l.id));
            }
        }
    }

    /// Lidarr reads the album anew and a refresh that began before writes back what it had read.
    fn refresh_loses_the_pin(&mut self, album: i64) {
        let a = self.album(album);
        a.on = a.editions.iter().max_by_key(|e| e.songs.len()).unwrap().id;
        a.any = true;
    }
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

impl LidarrConnector for Fake {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn LidarrApi>, ArrError> {
        Ok(Box::new(self.clone()))
    }
}

fn now<T: Send + 'static>(r: Result<T, ArrError>) -> Fut<'static, T> {
    Box::pin(async move { r })
}

fn song_on(a: &Album, edition: &Edition, n: u32) -> SongOn {
    SongOn {
        track: edition.id * 100 + i64::from(n),
        recording: rec(n),
        title: format!("Song {n}"),
        length_ms: u64::from(200 + n) * 1000,
        file: a
            .files
            .iter()
            .find(|f| f.songs.contains(&n))
            .map_or(0, |f| f.id),
    }
}

impl LidarrApi for Fake {
    fn status(&self) -> Fut<'_, ArrStatus> {
        now(Err(ArrError::Unsupported))
    }
    fn quality_profiles(&self) -> Fut<'_, Vec<Named>> {
        now(Err(ArrError::Unsupported))
    }
    fn metadata_profiles(&self) -> Fut<'_, Vec<Named>> {
        now(Err(ArrError::Unsupported))
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        now(Ok(vec![RootFolder {
            id: 1,
            path: "/music".into(),
            free_space: None,
        }]))
    }
    fn add_album(&self, _: &AddAlbum) -> Fut<'_, AlbumSent> {
        now(Err(ArrError::Unsupported))
    }
    fn add_album_told(&self, a: &AddAlbum, opens: Opens) -> Fut<'_, AlbumSent> {
        let mut w = self.0.lock().unwrap();
        let Some(i) = w.albums.iter().position(|x| group(x.id) == a.mbid) else {
            return now(Err(ArrError::Invalid(
                "Lidarr does not know this album.".into(),
            )));
        };
        let was = w.albums[i].watched;
        let id = w.albums[i].id;
        (w.albums[i].there, w.albums[i].watched) = (true, true);
        w.log.push(format!("add {id}"));
        opens(&Opening {
            artist: 8,
            album: id,
            albums: if was { vec![] } else { vec![id] },
            ..Opening::default()
        });
        drop(w);
        let search = if a.search { self.search(id) } else { None };
        now(Ok(AlbumSent {
            id,
            search,
            switched_on: !was,
        }))
    }
    fn own_grabs(&self, _: i64, search: i64) -> Fut<'_, Option<Vec<String>>> {
        let w = self.0.lock().unwrap();
        now(Ok(w
            .searches
            .iter()
            .find(|s| s.0 == search)
            .map(|s| s.1.clone())))
    }
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool> {
        let mut w = self.0.lock().unwrap();
        if a.unwatch && w.albums.iter().any(|x| x.id == a.id) {
            w.album(a.id).watched = false;
        }
        w.queue.retain(|l| !a.downloads.contains(&l.id) || l.stuck);
        now(Ok(true))
    }
    fn add_artist(&self, _: &AddArtist, _: Opens) -> Fut<'_, ArtistSent> {
        now(Err(ArrError::Unsupported))
    }
    fn stop_artist(&self, _: &ArtistStop) -> Fut<'_, bool> {
        now(Ok(true))
    }
    fn album_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>> {
        let w = self.0.lock().unwrap();
        let a = w.albums.iter().find(|a| a.there && group(a.id) == mbid);
        now(Ok(a.map(|a| LidarrProgress {
            id: a.id,
            files: u32::try_from(a.files.len()).unwrap(),
            tracks: u32::try_from(a.edition(a.on).songs.len()).unwrap(),
        })))
    }
    fn artist_progress(&self, _: &str) -> Fut<'_, Option<LidarrProgress>> {
        now(Ok(None))
    }
    fn numbers(&self, mbid: &str, _: bool) -> Fut<'_, Option<(i64, i64)>> {
        let w = self.0.lock().unwrap();
        let a = w.albums.iter().find(|a| a.there && group(a.id) == mbid);
        now(Ok(a.map(|a| (a.id, 8))))
    }
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>> {
        let mut w = self.0.lock().unwrap();
        let l = w
            .album(album)
            .files
            .iter()
            .map(|f| f.path.clone())
            .collect();
        now(Ok(l))
    }
    fn queued(&self) -> Fut<'_, Vec<Queued>> {
        let w = self.0.lock().unwrap();
        let rows = w.queue.iter().zip(1..).map(|(l, row)| Queued {
            artist: 8,
            album: l.album,
            row,
            download: l.id.clone(),
            name: "Radiohead - Album".into(),
            stuck: l.stuck.then(|| "Has unmatched tracks".to_owned()),
        });
        now(Ok(rows.collect()))
    }
    fn song_files(&self, download: &str) -> Fut<'_, Vec<SongFile>> {
        let w = self.0.lock().unwrap();
        let l = w.queue.iter().find(|l| l.id == download).unwrap();
        let files = l.edition.songs.iter().map(|n| SongFile {
            path: format!("/downloads/{download}/{n}.flac"),
            title: format!("Song {n}"),
            artist: "Radiohead".into(),
            album: "Album".into(),
            length_ms: u64::from(200 + n) * 1000,
            quality: json!({}),
            ..SongFile::default()
        });
        now(Ok(files.collect()))
    }
    fn take_song(&self, t: &TakeSong) -> Fut<'_, bool> {
        let mut w = self.0.lock().unwrap();
        let n = u32::try_from(t.track - t.release * 100).unwrap();
        w.album(t.album).on = t.release;
        w.put(t.album, &[n], Some(&t.download));
        w.log.push(format!("take {n}"));
        now(Ok(true))
    }
    fn turn_down(&self, row: i64, _: bool) -> Fut<'_, ()> {
        let mut w = self.0.lock().unwrap();
        let l = w.queue.remove(usize::try_from(row).unwrap() - 1);
        w.turned.push(l.id);
        now(Ok(()))
    }
    fn song_wanted(&self, _: i64) -> Fut<'_, Option<engine_requests::song::SongWanted>> {
        now(Ok(None)) // no album here is a single
    }
    fn album_now(&self, album: i64) -> Fut<'_, AlbumNow> {
        let mut w = self.0.lock().unwrap();
        let a = w.album(album).clone();
        let e = a.edition(a.on).clone();
        let songs: Vec<SongOn> = e.songs.iter().map(|n| song_on(&a, &e, *n)).collect();
        now(Ok(AlbumNow {
            mbid: group(a.id),
            artist: 8,
            artist_mbid: ARTIST.into(),
            artist_name: "Radiohead".into(),
            artist_dir: "/music/Radiohead".into(),
            watched: a.watched,
            any: a.any,
            release: a.on,
            release_mbid: release(a.on),
            files: a
                .files
                .iter()
                .map(|f| AlbumFile {
                    id: f.id,
                    path: f.path.clone(),
                    size: f.size,
                    songs: songs.iter().filter(|s| s.file == f.id).cloned().collect(),
                })
                .collect(),
            songs,
        }))
    }
    fn pin_song(&self, album: i64, p: &SongPin) -> Fut<'_, Option<Pinned>> {
        let mut w = self.0.lock().unwrap();
        w.log.push(format!("pin {album}"));
        let a = w.album(album);
        let mut l = a.editions.clone();
        // By the recording, or else by title and length, as the real one.
        let all = l.iter().flat_map(|e| e.songs.clone());
        let known = all.clone().any(|n| rec(n) == p.recording);
        let same = |n: u32| {
            let named = format!("Song {n}") == p.title;
            rec(n) == p.recording
                || (!known && named && p.length_ms == 200_000 + u64::from(n) * 1000)
        };
        l.retain(|e| e.songs.iter().any(|n| same(*n)));
        l.sort_by_key(|e| (release(e.id) != p.release, e.songs.len()));
        let Some(e) = l.first() else {
            return now(Ok(None));
        };
        (a.on, a.any) = (e.id, false);
        let n = e.songs.iter().find(|n| same(**n)).unwrap();
        now(Ok(Some(Pinned {
            release: e.id,
            release_mbid: release(e.id),
            track: e.id * 100 + i64::from(*n),
            songs: u32::try_from(e.songs.len()).unwrap(),
        })))
    }
    fn any_release(&self, mbid: &str, on: i64) -> Fut<'_, ()> {
        let mut w = self.0.lock().unwrap();
        let a = w.albums.iter_mut().find(|a| group(a.id) == mbid).unwrap();
        (a.on, a.any) = (on, true);
        now(Ok(()))
    }
    fn file_downloads(&self, album: i64) -> Fut<'_, Vec<(i64, String)>> {
        let mut w = self.0.lock().unwrap();
        // As two answers: this one is from after it happened.
        if let Some((false, f)) = w.meanwhile.take_if(|(at_off, _)| !*at_off) {
            f(&mut w);
        }
        let l = w.album(album).files.iter();
        let l = l.filter_map(|f| Some((f.id, f.from.clone()?))).collect();
        now(Ok(l))
    }
    fn watch_grabs(&self, _: i64, after: i64) -> Fut<'_, Vec<String>> {
        let w = self.0.lock().unwrap();
        assert_eq!(after, w.event);
        now(Ok(w.by_itself.clone()))
    }
    fn lying(&self, _: &str) -> Fut<'_, Option<Vec<Lying>>> {
        now(Ok(self.0.lock().unwrap().lying.clone()))
    }
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        now(Ok(self.0.lock().unwrap().homes.clone()))
    }
    fn last_event(&self, _: i64) -> Fut<'_, Option<i64>> {
        now(Ok(Some(self.0.lock().unwrap().event)))
    }
    fn songs_past(&self, _: i64) -> Fut<'_, Vec<SongPast>> {
        let w = self.0.lock().unwrap();
        let l = w.past.iter().map(|(n, from)| SongPast {
            recording: rec(*n),
            title: format!("Song {n}"),
            from: from.clone(),
        });
        now(Ok(l.collect()))
    }
    fn drop_file(&self, album: i64, file: i64, path: &str) -> Fut<'_, bool> {
        let mut w = self.0.lock().unwrap();
        if w.no_drop {
            return now(Err(ArrError::Unsupported));
        }
        if w.drop_fails {
            return now(Err(ArrError::Http(409, "root folder is missing".into())));
        }
        let a = w.album(album);
        let n = a.files.len();
        a.files.retain(|f| f.id != file || f.path != path);
        let gone = a.files.len() < n;
        if gone {
            if let Some(d) = &w.disk {
                std::fs::remove_file(path.replacen("/music", d.0.to_str().unwrap(), 1)).unwrap();
            }
            w.dropped.push(file);
        }
        now(Ok(gone))
    }
    fn drops_files(&self) -> bool {
        !self.0.lock().unwrap().no_drop
    }
    fn unwatch(&self, album: i64) -> Fut<'_, bool> {
        let mut w = self.0.lock().unwrap();
        w.album(album).watched = false;
        if let Some((true, f)) = w.meanwhile.take_if(|(at_off, _)| *at_off) {
            f(&mut w);
        }
        now(Ok(true))
    }
    fn not_stuck(&self, _: i64, _: &str) -> Fut<'_, bool> {
        now(Ok(true))
    }
    fn settle(&self, a: &engine_requests::lidarr::Settle, _: Opens) -> Fut<'_, bool> {
        for id in &a.albums {
            self.0.lock().unwrap().album(*id).watched = true;
        }
        now(Ok(true))
    }
    fn search_album(&self, album: i64, _: &str) -> Fut<'_, Option<i64>> {
        now(Ok(self.search(album)))
    }
}

impl Fake {
    fn search(&self, album: i64) -> Option<i64> {
        let mut w = self.0.lock().unwrap();
        w.log.push(format!("search {album}"));
        let mut got = Vec::new();
        if !w.offers.is_empty() {
            let (id, edition) = w.offers.remove(0);
            got.push(id.clone());
            w.queue.push(Load {
                id,
                album,
                edition,
                stuck: false,
            });
        }
        let n = i64::try_from(w.searches.len()).unwrap() + 900;
        w.searches.push((n, got));
        Some(n)
    }
}

/// By the song, the edition with the fewest songs first.
struct Info(Vec<(u32, SongPlace)>);
impl MusicAlbumInfo for Info {
    fn tracks(&self, _: &str) -> AlbumFut<'_> {
        Box::pin(async { Ok(None) })
    }
    fn song_places(&self, song: &str) -> CatalogAnswer<'_, Vec<SongPlace>> {
        let l = self.0.iter().filter(|(n, _)| rec(*n) == song);
        let l = l.map(|(_, p)| p.clone()).collect();
        Box::pin(async { Ok(l) })
    }
    fn same_song_places(
        &self,
        song: &str,
        title: &str,
        _: &str,
    ) -> CatalogAnswer<'_, Vec<SongPlace>> {
        let is = |n: u32| rec(n) != song && format!("Song {n}") == title;
        let l = self.0.iter().filter(|(n, _)| is(*n));
        let l = l.map(|(_, p)| p.clone()).collect();
        Box::pin(async { Ok(l) })
    }
}

#[derive(Default)]
struct Scans(Mutex<Vec<PathBuf>>);
impl ImportTrigger for Scans {
    fn scan(&self, folder: PathBuf) {
        self.0.lock().unwrap().push(folder);
    }
}

struct Test {
    r: Rig,
    l: Fake,
    scans: Arc<Scans>,
}

fn edition(id: i64, songs: &[u32]) -> Edition {
    Edition {
        id,
        songs: songs.to_vec(),
    }
}

#[allow(clippy::type_complexity)]
/// Albums by id with their editions; the biggest one is on, as Lidarr does it.
fn world(albums: &[(i64, &[(i64, &[u32])])]) -> Test {
    let l = Fake::default();
    let mut places = Vec::new();
    for (id, editions) in albums {
        let editions: Vec<Edition> = editions.iter().map(|(i, s)| edition(*i, s)).collect();
        let on = editions.iter().max_by_key(|e| e.songs.len()).unwrap().id;
        for (e, n) in editions
            .iter()
            .flat_map(|e| e.songs.iter().map(move |n| (e, *n)))
        {
            places.push((
                n,
                SongPlace {
                    group: group(*id),
                    release: release(e.id),
                    title: format!("Album {id}"),
                    primary_type: Some("Album".into()),
                    tracks: u32::try_from(e.songs.len()).unwrap(),
                    grade: 0,
                    length_ms: 200_000 + u64::from(n) * 1000,
                },
            ));
        }
        l.0.lock().unwrap().albums.push(Album {
            id: *id,
            there: false,
            watched: false,
            any: true,
            on,
            editions,
            files: Vec::new(),
        });
    }
    places.sort_by_key(|(_, p)| p.tracks);
    let scans = Arc::new(Scans::default());
    let mut r = rig_on(Arc::new(l.clone()));
    r.music = r
        .music
        .clone()
        .with_songs(Arc::new(Info(places)), Arc::clone(&scans) as _);
    connect(&r);
    let disk = Disk::new();
    roots(&r, &disk.0);
    l.0.lock().unwrap().disk = Some(disk);
    Test { r, l, scans }
}

/// The folder of the library.
fn roots(r: &Rig, at: &Path) {
    let at = at.display();
    sql(r, &format!("UPDATE library SET roots = '[\"{at}\"]'"));
}

impl Test {
    fn w(&self) -> std::sync::MutexGuard<'_, World> {
        self.l.0.lock().unwrap()
    }
    fn ask_as(
        &self,
        who: &engine_requests::Actor,
        kind: MusicRequestKind,
        mbid: String,
        title: &str,
    ) -> Id {
        let n = NewMusicRequest {
            kind,
            mbid,
            title: title.into(),
            artist: Some("Radiohead".into()),
        };
        self.r.music.create(who, n).unwrap().id
    }
    fn song(&self, n: u32) -> Id {
        let who = self.r.admin;
        self.ask_as(&who, MusicRequestKind::Track, rec(n), &format!("Song {n}"))
    }
    fn whole(&self, album: i64) -> Id {
        let who = self.r.admin;
        self.ask_as(&who, MusicRequestKind::Album, group(album), "Whole")
    }
    fn offers(&self, id: &str, e: &Edition) {
        self.w().offers.push((id.into(), e.clone()));
    }
    async fn round(&self) {
        self.r.music.lidarr_run().await.unwrap();
    }
    /// The library reads the disk, as the scanner does: what is held back it does not see.
    fn scan(&self) {
        let files: Vec<File> = self
            .w()
            .albums
            .iter()
            .flat_map(|a| a.files.clone())
            .collect();
        for f in files {
            let at = PathBuf::from(f.path.replace("/music/", "/media/music/"));
            let known =
                MusicAvailabilityRepo::files_ending(&self.r.store, std::slice::from_ref(&at));
            if known.unwrap().is_none() && !self.r.music.holds_back(&at) {
                put(&self.r, &at, f.songs[0]);
            }
        }
    }
    fn library(&self) -> Vec<String> {
        self.r
            .store
            .db()
            .read_blocking(|c| {
                let mut st = c
                    .prepare("SELECT title FROM item WHERE kind = 'track' ORDER BY title")
                    .unwrap();
                let l = st.query_map([], |r| r.get(0)).unwrap();
                Ok(l.map(Result::unwrap).collect())
            })
            .unwrap()
    }
    /// The song came, whatever else did: what Lidarr keeps in the end.
    fn kept(&self, album: i64) -> Vec<u32> {
        let mut l: Vec<u32> = self
            .w()
            .album(album)
            .files
            .iter()
            .flat_map(|f| f.songs.clone())
            .collect();
        l.sort_unstable();
        l
    }
    fn others(&self, id: Id) -> Option<u32> {
        let q = self.r.music.get(&self.r.admin, id).unwrap();
        Some(self.r.music.songs_from(&[q]).get(&id)?.other_songs)
    }
    /// Rounds until the library has what came.
    async fn until_read(&self) {
        for _ in 0..3 {
            self.round().await;
            self.scan();
        }
        self.round().await;
    }
}

fn put(r: &Rig, at: &Path, n: u32) {
    let album = at.parent().unwrap().file_name().unwrap().to_str().unwrap();
    let up = |kind, title: &str, key: String, parent, files| ItemUpsert {
        library: r.lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{key}-lk"),
        content_key: format!("{key}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files,
    };
    let file = FileUpsert {
        dir: DirRef {
            library: r.lib,
            abs_path: at.parent().unwrap().to_owned(),
        },
        name: at.file_name().unwrap().to_str().unwrap().into(),
        size: 10,
        mtime_ns: 20,
        created_ms: None,
        inode: None,
        kind: FileKind::Audio,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    };
    r.store
        .upsert_batch(vec![
            up(ItemKind::Artist, "Radiohead", "artist".into(), None, vec![]),
            up(
                ItemKind::Album,
                album,
                album.into(),
                Some(ParentRef::InBatch(0)),
                vec![],
            ),
            up(
                ItemKind::Track,
                &format!("Song {n}"),
                format!("{album}-{n}"),
                Some(ParentRef::InBatch(1)),
                vec![file],
            ),
        ])
        .unwrap();
}

fn sql(r: &Rig, text: &str) {
    let text = text.to_owned();
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn().execute_batch(&text).unwrap();
            Ok(())
        })
        .unwrap();
}

// ---- what comes ----

#[tokio::test]
async fn of_a_single_with_three_songs_only_the_song_stays() {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4]), (71, &[1, 2, 3])])]);
    t.offers("D", &edition(71, &[1, 2, 3]));
    let id = t.song(1);
    t.round().await;
    {
        let w = t.w();
        assert_eq!(
            w.log,
            ["add 7", "pin 7", "search 7"],
            "pinned before the search"
        );
        assert_eq!((w.albums[0].on, w.albums[0].any), (71, false));
    }
    assert_eq!(t.others(id), Some(0));
    t.w().import();
    // The library looks before we do: it sees nothing of it.
    t.scan();
    assert!(t.library().is_empty(), "{:?}", t.library());
    t.round().await;
    assert_eq!(
        t.kept(7),
        [1, 2, 3],
        "nothing goes before the song is read in"
    );
    t.scan();
    assert_eq!(t.library(), ["Song 1"], "the others are never seen");
    t.round().await;
    assert_eq!(t.kept(7), [1]);
    assert_eq!(said(&t.r, id), (RequestState::Available, None));
    assert_eq!(t.library(), ["Song 1"]);
    assert!(!t.w().album(7).watched, "Lidarr would load the rest again");
    assert_eq!(t.others(id), Some(0));
}

#[tokio::test]
async fn a_song_that_is_only_on_an_album_comes_alone() {
    let all: Vec<u32> = (1..=12).collect();
    let t = world(&[(7, &[(70, &all)])]);
    t.offers("D", &edition(70, &all));
    let id = t.song(1);
    t.round().await;
    t.w().import();
    t.until_read().await;
    assert_eq!(state(&t.r, id), RequestState::Available);
    assert_eq!(
        (t.kept(7), t.library()),
        (vec![1], vec!["Song 1".to_owned()])
    );
    assert_eq!(t.w().dropped.len(), 11);
    // Nobody searches for the rest.
    later(&t.r, 86_400_000);
    t.round().await;
    assert_eq!(t.w().searches.len(), 1);
}

#[tokio::test]
async fn of_three_releases_the_smallest_is_taken_and_only_that_one() {
    let t = world(&[
        (5, &[(50, &[1, 2, 3, 4, 5, 6])]),
        (6, &[(60, &[1])]),
        (7, &[(70, &[1, 2])]),
    ]);
    t.offers("D", &edition(60, &[1]));
    let id = t.song(1);
    t.round().await;
    assert_eq!(t.w().log, ["add 6", "pin 6", "search 6"]);
    t.w().import();
    t.until_read().await;
    assert_eq!(state(&t.r, id), RequestState::Available);
    assert!(t.w().dropped.is_empty());
    let q = t.r.music.get(&t.r.admin, id).unwrap();
    let from = t.r.music.songs_from(&[q])[&id].clone();
    assert_eq!((from.release_group, from.other_songs), (group(6), 0));
}

#[tokio::test]
async fn a_release_lidarr_does_not_know_gives_way_to_the_next() {
    let t = world(&[(6, &[(60, &[1])]), (7, &[(70, &[1, 2])])]);
    t.w().albums.retain(|a| a.id != 6);
    let id = t.song(1);
    t.round().await;
    assert_eq!(t.w().log, ["add 7", "pin 7", "search 7"]);
    assert_eq!(state(&t.r, id), RequestState::Processing);
}

#[tokio::test]
async fn a_refresh_in_between_does_not_bring_the_big_edition() {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4, 5]), (71, &[1])])]);
    let id = t.song(1);
    t.round().await;
    t.w().refresh_loses_the_pin(7);
    t.round().await;
    {
        let w = t.w();
        assert_eq!(
            (w.albums[0].on, w.albums[0].any),
            (71, false),
            "{:?}",
            w.log
        );
    }
    assert_eq!(state(&t.r, id), RequestState::Processing);
}

#[tokio::test]
async fn out_of_a_bigger_download_lidarr_turns_down_the_one_song_is_taken() {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4, 5]), (71, &[1])])]);
    t.offers("D", &edition(70, &[1, 2, 3, 4, 5]));
    let id = t.song(1);
    t.round().await;
    t.w().import();
    assert!(t.w().queue[0].stuck);
    t.until_read().await;
    assert_eq!(said(&t.r, id), (RequestState::Available, None));
    assert_eq!(t.kept(7), [1]);
    let w = t.w();
    assert_eq!(w.turned, ["D"], "the rest goes with the download");
    assert!(w.dropped.is_empty() && w.queue.is_empty());
}

#[tokio::test]
async fn two_people_ask_for_the_same_song_and_it_comes_once() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    t.offers("D", &edition(70, &[1, 2]));
    let id = t.song(1);
    let other = user(&t.r, 2);
    let again = t.r.music.create(
        &other,
        NewMusicRequest {
            kind: MusicRequestKind::Track,
            mbid: rec(1),
            title: "Song 1".into(),
            artist: None,
        },
    );
    // The one that is there, or "already requested" for who may not see it.
    assert!(again.is_err() || again.is_ok_and(|a| a.id == id));
    t.round().await;
    t.w().import();
    t.until_read().await;
    assert_eq!(t.w().searches.len(), 1);
    assert_eq!(
        (state(&t.r, id), t.kept(7)),
        (RequestState::Available, vec![1])
    );
}

// ---- several songs of one album ----

fn sent(t: &Test) -> (usize, usize) {
    let w = t.w();
    (w.searches.len(), w.offers.len())
}

#[tokio::test]
async fn two_songs_of_an_album_asked_for_at_once_share_one_download() {
    // Each has a single of its own; the album has both and is taken once.
    let t = world(&[
        (7, &[(70, &[1, 2, 3, 4])]),
        (8, &[(80, &[1])]),
        (9, &[(90, &[2])]),
    ]);
    t.offers("D", &edition(70, &[1, 2, 3, 4]));
    t.offers("TWICE", &edition(70, &[1, 2, 3, 4]));
    let (a, b) = (t.song(1), t.song(2));
    t.round().await;
    assert_eq!(sent(&t), (1, 1));
    assert_eq!(t.w().log, ["add 7", "pin 7", "search 7"]);
    t.w().import();
    t.scan();
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 2]);
    assert_eq!(t.library(), ["Song 1", "Song 2"]);
    for id in [a, b] {
        assert_eq!(said(&t.r, id), (RequestState::Available, None));
    }
    assert!(!t.w().album(7).watched);
    later(&t.r, 86_400_000);
    t.round().await;
    assert_eq!(sent(&t), (1, 1), "nothing is searched afterwards");
}

#[tokio::test]
async fn a_song_without_company_still_comes_as_its_single() {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4])]), (8, &[(80, &[1])])]);
    t.offers("D", &edition(80, &[1]));
    t.song(1);
    t.round().await;
    assert_eq!(t.w().log, ["add 8", "pin 8", "search 8"]);
}

#[tokio::test]
async fn a_second_person_during_the_download_joins_it() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let a = t.song(1);
    t.round().await;
    let u = user(&t.r, 5);
    let b = t.ask_as(&u, MusicRequestKind::Track, rec(2), "Song 2");
    let _ = t.r.music.approve(&t.r.admin, b);
    t.round().await;
    assert_eq!(state(&t.r, b), RequestState::Processing);
    t.w().import();
    t.until_read().await;
    assert_eq!((t.kept(7), sent(&t).0), (vec![1, 2], 1));
    assert_eq!(
        (state(&t.r, a), state(&t.r, b)),
        (RequestState::Available, RequestState::Available)
    );
}

#[tokio::test]
async fn a_song_asked_for_after_the_import_and_before_the_clean_up_joins_too() {
    let (t, a) = attacked(|t| {
        t.song(3);
    })
    .await;
    assert_eq!((t.kept(7), sent(&t).0), (vec![1, 3], 1));
    assert_eq!(
        (state(&t.r, a), t.library().len()),
        (RequestState::Available, 2)
    );
}

#[tokio::test]
async fn what_is_left_goes_only_when_the_last_song_is_in_the_library() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let (a, b) = (t.song(1), t.song(2));
    t.round().await;
    // Song 2 is not read: its file has not come yet.
    t.w().import();
    let late = {
        let mut w = t.w();
        let l = &mut w.album(7).files;
        let i = l.iter().position(|f| f.songs == [2]).unwrap();
        l.remove(i)
    };
    t.until_read().await;
    assert_eq!(
        (state(&t.r, a), state(&t.r, b)),
        (RequestState::Available, RequestState::Processing)
    );
    assert_eq!(t.kept(7), [1, 3], "somebody still waits");
    assert_eq!(t.library(), ["Song 1"]);
    // Who asked first takes the request away: the song stays all the same.
    t.r.music.delete(&t.r.admin, a).unwrap();
    t.w().album(7).files.push(late);
    t.until_read().await;
    assert_eq!(
        (t.kept(7), state(&t.r, b)),
        (vec![1, 2], RequestState::Available)
    );
    assert_eq!(sent(&t).0, 1);
}

#[tokio::test]
async fn when_the_other_song_never_comes_the_rest_goes_with_giving_up() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let (_, b) = (t.song(1), t.song(2));
    t.round().await;
    t.w().import();
    t.w().album(7).files.retain(|f| f.songs != [2]);
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 3]);
    for _ in 0..40 {
        later(&t.r, 86_400_000);
        t.round().await;
    }
    assert_eq!((t.kept(7), state(&t.r, b)), (vec![1], RequestState::Failed));
}

#[tokio::test]
async fn one_taken_back_leaves_the_download_to_the_other() {
    for first in [true, false] {
        let t = world(&[(7, &[(70, &[1, 2, 3])])]);
        t.offers("D", &edition(70, &[1, 2, 3]));
        let (a, b) = (t.song(1), t.song(2));
        t.round().await;
        let (gone, stays, n) = if first { (a, b, 2) } else { (b, a, 1) };
        t.r.music.delete_and_stop(&t.r.admin, gone).await.unwrap();
        t.round().await;
        assert_eq!(t.w().queue.len(), 1, "it goes on");
        t.w().import();
        t.until_read().await;
        assert_eq!(
            (t.kept(7), state(&t.r, stays)),
            (vec![n], RequestState::Available)
        );
    }
}

#[tokio::test]
async fn out_of_a_bigger_download_every_wanted_song_is_taken() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(99, &[1, 2, 3, 4, 5]));
    let (a, b) = (t.song(1), t.song(2));
    t.round().await;
    t.w().import();
    t.until_read().await;
    assert_eq!((t.kept(7), sent(&t).0), (vec![1, 2], 1));
    assert_eq!(t.w().turned, ["D"]);
    assert_eq!(
        (state(&t.r, a), state(&t.r, b)),
        (RequestState::Available, RequestState::Available)
    );
}

#[tokio::test]
async fn a_playlist_with_two_songs_of_an_album_loads_it_once() {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4])]), (8, &[(80, &[1])])]);
    t.offers("D", &edition(70, &[1, 2, 3, 4]));
    sql(&t.r, USER);
    sql(&t.r, "INSERT INTO playlist_import(id, user_id, name, source, created_at) VALUES (x'05', x'02', 'P', 'p.csv', 0);
               INSERT INTO playlist_import_song(id, import_id, song_key, gap, ord, title, artist, artists, album, state) VALUES
               (x'01', x'05', 'a', 0, 0, 'Song 1', 'Radiohead', '[]', 'Album 7', 'asked'),
               (x'02', x'05', 'b', 0, 1, 'Song 2', 'Radiohead', '[]', 'Album 7 (Deluxe)', 'waiting')");
    // The songs of a playlist go out one after the other: the second has no request yet.
    let a = t.song(1);
    t.round().await;
    assert_eq!(t.w().log, ["add 7", "pin 7", "search 7"]);
    t.w().import();
    t.until_read().await;
    assert_eq!(
        (t.kept(7), state(&t.r, a)),
        (vec![1, 2], RequestState::Available)
    );
    let b = t.song(2);
    t.until_read().await;
    assert_eq!((state(&t.r, b), sent(&t).0), (RequestState::Available, 1));
    assert_eq!(t.kept(7), [1, 2]);
}

#[tokio::test]
async fn a_song_and_its_album_at_once_bring_the_album() {
    for album_first in [true, false] {
        let t = world(&[(7, &[(70, &[1, 2, 3])])]);
        t.offers("D", &edition(70, &[1, 2, 3]));
        let (song, album) = if album_first {
            let a = t.whole(7);
            (t.song(1), a)
        } else {
            let s = t.song(1);
            (s, t.whole(7))
        };
        t.round().await;
        assert!(t.w().album(7).any, "every edition is right");
        t.w().import();
        t.until_read().await;
        assert_eq!(t.kept(7), [1, 2, 3], "album first: {album_first}");
        assert!(t.w().dropped.is_empty());
        assert_eq!(state(&t.r, song), RequestState::Available);
        assert_eq!(state(&t.r, album), RequestState::Available);
        assert_eq!(t.library().len(), 3);
        assert_eq!(t.others(song), Some(2), "it came with two others");
    }
}

#[tokio::test]
async fn the_whole_album_can_be_asked_for_after_the_song() {
    let t = world(&[(7, &[(70, &[1, 2, 3]), (71, &[1, 2])])]);
    t.offers("D", &edition(71, &[1, 2]));
    t.song(1);
    t.round().await;
    t.w().import();
    t.until_read().await;
    assert_eq!(t.kept(7), [1]);
    t.offers("E", &edition(70, &[1, 2, 3]));
    let album = t.whole(7);
    t.round().await;
    {
        let w = t.w();
        let a = &w.albums[0];
        assert_eq!((a.on, a.any, a.watched), (70, true, true));
    }
    t.w().import();
    t.until_read().await;
    assert_eq!(state(&t.r, album), RequestState::Available);
    assert_eq!(t.kept(7), [1, 2, 3]);
}

#[tokio::test]
async fn a_song_that_is_here_is_not_loaded() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    put(
        &t.r,
        Path::new("/media/music/Radiohead/Old/01 Song 1.flac"),
        1,
    );
    // Its tags carry no id; the length tells with artist and title.
    sql(
        &t.r,
        "INSERT INTO media_info(file_id, duration_ms) SELECT id, 201000 FROM file",
    );
    let id = t.song(1);
    t.round().await;
    assert_eq!(state(&t.r, id), RequestState::Available);
    assert!(t.w().log.is_empty(), "{:?}", t.w().log);
}

#[tokio::test]
async fn a_download_that_fails_is_followed_by_another_search() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    t.offers("D", &edition(70, &[1, 2]));
    let id = t.song(1);
    t.round().await;
    t.round().await;
    t.w().queue.clear(); // it failed, and Lidarr does not look again
    t.offers("E", &edition(70, &[1, 2]));
    for _ in 0..4 {
        later(&t.r, 6 * MIN);
        t.round().await;
    }
    assert_eq!(t.w().searches.len(), 2);
    t.w().import();
    t.until_read().await;
    assert_eq!(
        (state(&t.r, id), t.kept(7)),
        (RequestState::Available, vec![1])
    );
}

#[tokio::test]
async fn what_lidarr_takes_by_itself_after_a_failure_is_ours_too() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    t.offers("D", &edition(70, &[1, 2]));
    t.song(1);
    t.round().await;
    {
        let mut w = t.w();
        w.queue[0].id = "AGAIN".into();
        w.by_itself = vec!["AGAIN".into()];
        w.import();
    }
    t.until_read().await;
    assert_eq!(t.kept(7), [1]);
}

#[tokio::test]
async fn a_lidarr_that_deletes_nothing_leaves_the_others_and_says_so() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.w().no_drop = true;
    t.offers("D", &edition(70, &[1, 2, 3]));
    let id = t.song(1);
    t.round().await;
    assert_eq!(
        t.others(id),
        Some(2),
        "said from the start, not only at the end"
    );
    t.w().import();
    t.until_read().await;
    assert_eq!(state(&t.r, id), RequestState::Available);
    assert_eq!((t.kept(7), t.others(id)), (vec![1, 2, 3], Some(2)));
    assert_eq!(t.library().len(), 3, "kept files are not hidden for ever");
}

#[tokio::test]
async fn other_music_of_the_artist_is_kept_out_a_moment_at_most() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    t.offers("D", &edition(70, &[1, 2]));
    t.song(1);
    t.round().await;
    let own = Path::new("/media/music/Radiohead/By Hand/01 x.flac");
    assert!(
        !t.r.music
            .holds_back(Path::new("/media/music/Muse/A/01 x.flac"))
    );
    assert!(t.r.music.holds_back(own));
    later(&t.r, 2 * MIN);
    t.round().await;
    assert!(!t.r.music.holds_back(own));
    assert_eq!(*t.scans.0.lock().unwrap(), [own.parent().unwrap()]);
}

// ---- hostile cases: what must never go ----

/// The song and three others came, all from our download. `meanwhile` happens before we look.
async fn attacked(meanwhile: impl FnOnce(&Test)) -> (Test, Id) {
    let t = world(&[(7, &[(70, &[1, 2, 3, 4])])]);
    t.offers("D", &edition(70, &[1, 2, 3, 4]));
    let id = t.song(1);
    t.round().await;
    t.w().import();
    meanwhile(&t);
    t.until_read().await;
    (t, id)
}

/// The library has read a file all the same, as if it had been there before we knew.
fn read(t: &Test, n: u32) {
    let at = format!("/media/music/Radiohead/Album 7/{n:02} Song {n}.flac");
    put(&t.r, Path::new(&at), n);
}

const USER: &str =
    "INSERT INTO user(id, name, policy, config, created_at) VALUES (x'02', 'u', '{}', '{}', 0);";

#[tokio::test]
async fn nothing_happens_to_it_and_all_others_go() {
    let (t, id) = attacked(|_| ()).await;
    assert_eq!((t.kept(7), t.others(id)), (vec![1], Some(0)));
}

#[tokio::test]
async fn a_file_somebody_played_stays() {
    let (t, id) = attacked(|t| {
        read(t, 2);
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO user_item_data(user_id, content_key, play_count, updated_at) VALUES (x'02', 'Album 7-2-ck', 1, 0)");
    })
    .await;
    assert_eq!((t.kept(7), t.others(id)), (vec![1, 2], Some(1)));
}

#[tokio::test]
async fn a_file_that_plays_right_now_stays() {
    let (t, _) = attacked(|t| {
        read(t, 3);
        sql(&t.r, "INSERT INTO play_session(id, user_id, item_id, started_at, last_ping_at) SELECT x'01', x'02', id, 0, 0 FROM item WHERE kind = 'track'");
    })
    .await;
    assert_eq!(t.kept(7), [1, 3]);
}

#[tokio::test]
async fn a_liked_file_and_every_file_of_a_liked_album_stay() {
    let (t, _) = attacked(|t| {
        read(t, 2);
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO user_item_data(user_id, content_key, is_favorite, updated_at) VALUES (x'02', 'Album 7-2-ck', 1, 0)");
    })
    .await;
    assert_eq!(t.kept(7), [1, 2]);
    let (t, _) = attacked(|t| {
        (2..=4).for_each(|n| read(t, n));
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO user_item_data(user_id, content_key, is_favorite, updated_at) VALUES (x'02', 'Album 7-ck', 1, 0)");
    })
    .await;
    assert_eq!(t.kept(7), [1, 2, 3, 4]);
}

#[tokio::test]
async fn a_file_in_a_playlist_stays() {
    let (t, _) = attacked(|t| {
        read(t, 4);
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO playlist(id, user_id, name, media_type, created_at, updated_at) VALUES (x'03', x'02', 'P', 'audio', 0, 0); \
             INSERT INTO playlist_entry(id, playlist_id, pos, item_id, content_key, added_at) SELECT x'04', x'03', 1, id, content_key, 0 FROM item WHERE kind = 'track'");
    })
    .await;
    assert_eq!(t.kept(7), [1, 4]);
}

#[tokio::test]
async fn a_file_from_before_stays_also_when_a_better_one_took_its_place() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    {
        let mut w = t.w();
        w.album(7).there = true;
        w.put(7, &[2], Some("OLD"));
    }
    t.offers("D", &edition(70, &[1, 2, 3]));
    t.song(1);
    t.round().await;
    t.w().import(); // song 2 has a new number now, and came from our download
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 2]);
}

#[tokio::test]
async fn a_file_another_request_waits_for_stays() {
    let (t, _) = attacked(|t| {
        t.song(3);
    })
    .await;
    assert_eq!(t.kept(7), [1, 3]);
    // The same song under another number.
    let (t, _) = attacked(|t| {
        let who = t.r.admin;
        t.ask_as(&who, MusicRequestKind::Track, rec(99), "Song 4");
    })
    .await;
    assert_eq!(t.kept(7), [1, 4]);
}

#[tokio::test]
async fn a_song_a_playlist_from_a_file_still_misses_stays() {
    // Song 2 under its recording, Song 4 only by a title another service writes in its own way. Song 3 is there already.
    let (t, id) = attacked(|t| {
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO playlist_import(id, user_id, name, source, created_at) VALUES (x'05', x'02', 'P', 'p.csv', 0)");
        let two = rec(2);
        t.r.store
            .db()
            .write_blocking(move |tx| {
                let add = "INSERT INTO playlist_import_song(id, import_id, song_key, gap, ord, title, artist, artists, album, state, recording) \
                           VALUES (?1, x'05', ?2, 0, 0, ?2, 'R', '[]', '', ?3, ?4)";
                let c = tx.conn();
                c.execute(add, ([1u8], "Other", "asked", Some(&two))).unwrap();
                c.execute(add, ([2u8], "Song 4 - 2011 Remaster", "missing", None::<&str>)).unwrap();
                c.execute(add, ([3u8], "Song 3", "here", None::<&str>)).unwrap();
                Ok(())
            })
            .unwrap();
    })
    .await;
    assert_eq!((t.kept(7), t.others(id)), (vec![1, 2, 4], Some(2)));
}

#[tokio::test]
async fn nothing_goes_while_the_library_has_not_read_the_song() {
    let t = world(&[(7, &[(70, &[1, 2])])]);
    t.offers("D", &edition(70, &[1, 2]));
    let id = t.song(1);
    t.round().await;
    t.w().import();
    for _ in 0..5 {
        later(&t.r, 20 * MIN);
        t.round().await;
    }
    assert_eq!(t.kept(7), [1, 2]);
    assert!(t.w().album(7).watched && t.w().dropped.is_empty());
    assert_eq!(state(&t.r, id), RequestState::Processing);
    t.until_read().await;
    assert_eq!(
        (t.kept(7), state(&t.r, id)),
        (vec![1], RequestState::Available)
    );
}

#[tokio::test]
async fn an_artist_or_album_request_keeps_everything() {
    for (kind, mbid) in [
        (MusicRequestKind::Artist, ARTIST.to_owned()),
        (MusicRequestKind::Album, group(7)),
    ] {
        let (t, _) = attacked(|t| {
            let u = user(&t.r, 5);
            t.ask_as(&u, kind, mbid.clone(), "All");
        })
        .await;
        assert_eq!(t.kept(7), [1, 2, 3, 4], "{kind:?}");
        assert!(t.w().dropped.is_empty());
    }
}

#[tokio::test]
async fn a_declined_request_keeps_nothing() {
    let (t, _) = attacked(|t| {
        let u = user(&t.r, 5);
        let id = t.ask_as(&u, MusicRequestKind::Track, rec(3), "Song 3");
        t.r.music.decline(&t.r.admin, id, None).unwrap();
    })
    .await;
    assert_eq!(t.kept(7), [1]);
}

#[tokio::test]
async fn a_file_nobody_knows_the_song_of_stays() {
    let (t, _) = attacked(|t| {
        t.w().put(7, &[9], Some("D")); // no song of this edition
    })
    .await;
    assert_eq!(t.kept(7), [1, 9]);
}

/// It was there without a song, Lidarr matches it later and guesses our download as where it came from.
#[tokio::test]
async fn a_file_from_before_that_lidarr_matches_only_now_stays() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.w().album(7).there = true;
    let old = t.w().put(7, &[9], None);
    t.offers("D", &edition(70, &[1, 3]));
    t.song(1);
    t.round().await;
    {
        let mut w = t.w();
        w.import();
        let f = w.album(7).files.iter_mut().find(|f| f.id == old).unwrap();
        (f.songs, f.from) = (vec![2], Some("D".into()));
    }
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 2]);
}

#[tokio::test]
async fn files_of_an_unknown_or_foreign_download_stay() {
    let (t, _) = attacked(|t| {
        let mut w = t.w();
        for f in &mut w.album(7).files {
            match f.songs[0] {
                2 => f.from = None,
                3 => f.from = Some("BY HAND".into()),
                _ => {}
            }
        }
    })
    .await;
    assert_eq!(t.kept(7), [1, 2, 3]);
}

#[tokio::test]
async fn when_somebody_chose_another_edition_everything_stays() {
    let (t, _) = attacked(|t| {
        t.w().album(7).any = true;
    })
    .await;
    assert_eq!(t.kept(7), [1, 2, 3, 4]);
}

#[tokio::test]
async fn an_album_somebody_watched_already_comes_whole() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    (t.w().album(7).there, t.w().album(7).watched) = (true, true);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let id = t.song(1);
    t.round().await;
    assert_eq!(t.others(id), Some(2), "said at once");
    t.w().import();
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 2, 3]);
    assert!(t.w().album(7).watched && t.w().album(7).any);
}

#[tokio::test]
async fn a_delete_lidarr_refuses_ends_with_the_files_in_the_library() {
    let (t, id) = attacked(|t| t.w().drop_fails = true).await;
    assert_eq!(state(&t.r, id), RequestState::Processing);
    assert_eq!(t.library(), ["Song 1"], "the others are not seen meanwhile");
    for _ in 0..12 {
        t.round().await;
        t.scan();
    }
    t.round().await;
    assert_eq!(state(&t.r, id), RequestState::Available);
    assert_eq!((t.kept(7), t.others(id)), (vec![1, 2, 3, 4], Some(3)));
}

#[tokio::test]
async fn a_request_taken_back_deletes_nothing() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let id = t.song(1);
    t.round().await;
    t.w().import();
    t.r.music.delete(&t.r.admin, id).unwrap();
    t.until_read().await;
    assert_eq!(t.kept(7), [1, 2, 3]);
    assert_eq!(t.library().len(), 3);
}

/// A disk may write a name in another way than Lidarr does; the file is the same and its use counts.
#[test]
fn use_of_a_file_is_found_however_its_name_is_written() {
    let t = world(&[]);
    let apart = "/media/music/Bjo\u{308}rk/Album 7/02 Song 2.FLAC";
    put(&t.r, Path::new(apart), 2);
    let used = |at: &str| t.r.store.file_used(Path::new(at)).unwrap();
    assert!(!used("Bj\u{f6}rk/Album 7/02 Song 2.flac"));
    sql(&t.r, USER);
    sql(
        &t.r,
        "INSERT INTO user_item_data(user_id, content_key, rating, updated_at) VALUES (x'02', 'Album 7-2-ck', 8, 0)",
    );
    assert!(used("Bj\u{f6}rk/Album 7/02 Song 2.flac"));
    assert!(!used("Bj\u{f6}rk/Album 8/02 Song 2.flac"));
    assert!(used("02 Song 2.flac"), "without a folder nobody can tell");
}

// ---- the client ----

const ALBUM_JSON: &str = r#"{"id":7,"foreignAlbumId":"11111111-0000-4000-8000-000000000007","artistId":8,"monitored":true,"anyReleaseOk":ANY,
  "artist":{"artistName":"Radiohead","path":"/music/Radiohead","foreignArtistId":"a74b1b7f-71a5-4011-9441-d0b5e4122711"},
  "releases":[{"id":70,"foreignReleaseId":"22222222-0000-4000-8000-000000000070","status":"Official","trackCount":9,"monitored":BIG},
   {"id":71,"foreignReleaseId":"22222222-0000-4000-8000-000000000071","status":"Official","trackCount":2,"monitored":SMALL},
   {"id":72,"foreignReleaseId":"22222222-0000-4000-8000-000000000072","status":"Bootleg","trackCount":1,"monitored":false}]}"#;

fn album_json(pinned: bool) -> String {
    ALBUM_JSON
        .replace("ANY", if pinned { "false" } else { "true" })
        .replace("BIG", if pinned { "false" } else { "true" })
        .replace("SMALL", if pinned { "true" } else { "false" })
}

fn pin() -> SongPin {
    SongPin {
        mbid: group(7),
        release: release(999), // Lidarr does not have that one
        recording: rec(1),
        title: "Song 1".into(),
        length_ms: 201_000,
    }
}

#[tokio::test]
async fn client_allows_exactly_the_smallest_official_edition_with_the_song() {
    let track =
        json!([{"id": 711, "foreignRecordingId": rec(1), "title": "Song 1", "duration": 201_000}]);
    let t = MockTransport::new()
        .route("/track", 200, &track.to_string())
        .route("/album/7", 200, &album_json(false));
    let c = LidarrClient::new(t, Url::parse("http://192.168.1.5:8686").unwrap(), "k");
    // This mock never takes the change, which has to end as an error and not as a pin.
    tokio::time::pause();
    assert!(c.pin_song(7, &pin()).await.is_err());
    let all = c.transport().requests();
    let put = all.iter().find(|r| r.method == Method::Put).unwrap();
    let body: Value = serde_json::from_slice(put.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["anyReleaseOk"], false);
    let on: Vec<(i64, bool)> = body["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_i64().unwrap(), r["monitored"].as_bool().unwrap()))
        .collect();
    assert_eq!(on, [(70, false), (71, true), (72, false)]);
}

#[tokio::test]
async fn client_deletes_a_file_only_while_its_number_is_that_path_of_that_album() {
    const AT: &str = "/music/Radiohead/Album 7/02 Song 2.flac";
    let has = |album: i64, path: &str| {
        let f = json!({"id": 5, "albumId": album, "path": path});
        let t = MockTransport::new().route("/trackfile/5", 200, &f.to_string());
        LidarrClient::new(t, Url::parse("http://192.168.1.5:8686").unwrap(), "k")
    };
    let deletes = |c: &LidarrClient<MockTransport>| -> Vec<String> {
        let all = c.transport().requests();
        let l = all.iter().filter(|r| r.method == Method::Delete);
        l.map(|r| r.url.path().to_owned()).collect()
    };
    let c = has(7, AT);
    assert!(c.drops_files());
    assert_eq!(c.drop_file(7, 5, AT).await, Ok(true));
    assert_eq!(deletes(&c), ["/api/v1/trackfile/5"]);
    for c in [has(8, AT), has(7, "/music/Radiohead/Other/02 Song 2.flac")] {
        assert_eq!(c.drop_file(7, 5, AT).await, Ok(false));
        assert!(deletes(&c).is_empty());
    }
    let c = has(7, AT);
    for (album, file, path) in [(0, 5, AT), (7, 0, AT), (7, 5, "")] {
        assert_eq!(c.drop_file(album, file, path).await, Ok(false));
    }
    assert!(c.transport().requests().is_empty());
}

#[tokio::test]
async fn client_leaves_an_album_without_the_song_alone() {
    let track = json!([{"id": 711, "foreignRecordingId": rec(5), "title": "Song 1 (Live)", "duration": 201_000}]);
    let t = MockTransport::new()
        .route("/track", 200, &track.to_string())
        .route("/album/7", 200, &album_json(false));
    let c = LidarrClient::new(t, Url::parse("http://192.168.1.5:8686").unwrap(), "k");
    assert_eq!(c.pin_song(7, &pin()).await.unwrap(), None);
    assert!(
        c.transport()
            .requests()
            .iter()
            .all(|r| r.method == Method::Get)
    );
}

#[tokio::test]
async fn client_reads_an_album_its_files_and_where_they_came_from() {
    let history = json!({"records": [
        {"albumId": 7, "eventType": "trackFileImported", "downloadId": "D", "data": {"FileId": "31"}},
        {"albumId": 7, "eventType": "trackFileImported", "data": {"fileId": "32"}},
        {"albumId": 9, "eventType": "trackFileImported", "downloadId": "D", "data": {"fileId": "33"}},
        {"albumId": 7, "eventType": "grabbed", "id": 52, "downloadId": "RSS", "date": "2026-01-01T10:00:00Z", "data": {"releaseSource": "Rss"}},
        {"albumId": 7, "eventType": "grabbed", "id": 50, "downloadId": "OLD", "date": "2027-01-01T10:00:00Z", "data": {"releaseSource": "Rss"}},
        {"albumId": 7, "eventType": "grabbed", "id": 53, "downloadId": "HAND", "date": "2027-01-01T10:00:00Z", "data": {"releaseSource": "InteractiveSearch"}}]});
    let tracks = json!([
        {"id": 711, "foreignRecordingId": rec(1), "title": "Song 1", "duration": 201_000, "trackFileId": 31},
        {"id": 712, "foreignRecordingId": rec(2), "title": "Song 2", "duration": 202_000, "trackFileId": 0}]);
    let t = MockTransport::new()
        .route("/history", 200, &history.to_string())
        .route("/trackfile", 200, r#"[{"id":31,"albumId":7,"path":"/music/Radiohead/A/1.flac"},{"id":40,"albumId":9,"path":"/x"}]"#)
        .route("/track", 200, &tracks.to_string())
        .route("/album/7", 200, &album_json(true));
    let c = LidarrClient::new(t, Url::parse("http://192.168.1.5:8686").unwrap(), "k");
    let a = c.album_now(7).await.unwrap();
    assert_eq!((a.release, a.any, a.watched), (71, false, true));
    assert_eq!(a.files.len(), 1);
    assert_eq!(a.files[0].songs[0].recording, rec(1));
    assert_eq!(c.file_downloads(7).await.unwrap(), [(31, "D".to_owned())]);
    // By Lidarr's own count and never by a clock: one of the two may be wrong.
    assert_eq!(c.last_event(7).await.unwrap(), Some(53));
    assert_eq!(c.watch_grabs(7, 51).await.unwrap(), ["RSS"]);
}

// ---- a recording nobody has to offer ----

/// The search can offer a recording that is on no official release: the same song comes as another recording.
#[tokio::test]
async fn a_recording_on_no_release_comes_as_the_same_song_from_another() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.offers("D", &edition(70, &[1, 2, 3]));
    let who = t.r.admin;
    let id = t.ask_as(&who, MusicRequestKind::Track, rec(99), "Song 1");
    t.round().await;
    assert_eq!(t.w().log, ["add 7", "pin 7", "search 7"]);
    t.w().import();
    t.until_read().await;
    let r = t.r.music.get(&who, id).unwrap();
    assert_eq!((r.state, r.error), (RequestState::Available, None));
    // Nowhere under any recording: then the album is what is left to ask for.
    let no = t.ask_as(&who, MusicRequestKind::Track, rec(98), "Song 50");
    t.round().await;
    let r = t.r.music.get(&who, no).unwrap();
    assert_eq!(r.state, RequestState::Failed);
    assert!(r.error.unwrap().contains("Frag das ganze Album an"));
}

/// A chart names another recording of the song than the one that was asked for.
#[tokio::test]
async fn a_song_asked_for_says_so_wherever_it_stands_and_keeps_its_cover() {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    let id = t.song(1);
    let named = |title: &str, by: &str| {
        let song = json!({"mbid": rec(77), "title": title, "artists": [{"name": by}]});
        let song = serde_json::from_value::<OutSong>(song).unwrap();
        t.r.music.flag_songs(&t.r.admin, &[song]).remove(0)
    };
    assert!(named("SONG 1", "Radiohead").requested.is_some());
    for (title, by) in [("Song 1 (Live)", "Radiohead"), ("Song 1", "Coldplay")] {
        assert!(named(title, by).requested.is_none(), "{title} {by}");
    }
    let cover = format!("/swiftly/v1/music/cover/release-group/{}", group(7));
    for bad in [
        "https://example.org/x.jpg",
        "/swiftly/v1/music/cover/release/../x",
    ] {
        t.r.music.note_cover(id, bad);
        assert!(t.r.music.song_covers().is_empty(), "{bad}");
    }
    t.r.music.note_cover(id, &cover);
    assert_eq!(t.r.music.song_covers()[&id.to_string()], cover);
}

// ---- music somebody asked to be deleted ----

/// Album 7 with three songs, all of it in Lidarr and in the library, and the service that takes the wishes.
async fn whole_album() -> (Test, engine_requests::Requests) {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    (t.w().album(7).there, t.w().album(7).watched) = (true, true);
    t.offers("D", &edition(70, &[1, 2, 3]));
    t.song(1);
    t.round().await;
    t.w().import();
    t.until_read().await;
    assert_eq!(t.library().len(), 3);
    // The stand-in reads every file as an artist and an album of its own; here they are one.
    sql(
        &t.r,
        "UPDATE item SET parent_id = (SELECT min(id) FROM item WHERE kind = 'album') WHERE kind = 'track';
         UPDATE item SET parent_id = (SELECT min(id) FROM item WHERE kind = 'artist') WHERE kind = 'album';",
    );
    sql(
        &t.r,
        &format!(
            "INSERT OR IGNORE INTO provider_ref(item_id, provider, external_id) \
         SELECT id, 'musicbrainz_release_group', '{}' FROM item WHERE kind = 'album'",
            group(7)
        ),
    );
    // The files are real: Lidarr calls their folder `/music`.
    let root = std::env::temp_dir().join(format!("swiftly-album-{}", item(&t, "artist", "")));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    for f in t.w().album(7).files.clone() {
        let at = PathBuf::from(f.path.replacen("/music", root.to_str().unwrap(), 1));
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, [0; 10]).unwrap();
    }
    let at = root.display();
    sql(
        &t.r,
        &format!(
            "UPDATE library SET roots = '[\"{at}\"]';
             UPDATE dir SET path = replace(path, '/media/music', '{at}');"
        ),
    );
    t.w().disk = Some(Disk(root));
    let store = Arc::new(t.r.store.clone());
    let wishes = engine_requests::Requests::new(engine_requests::RequestsConfig {
        repo: Arc::clone(&store) as _,
        arr: Arc::clone(&store) as _,
        avail: Arc::clone(&store) as _,
        settings: Arc::clone(&store) as _,
        users: Arc::clone(&store) as _,
        sink: Arc::clone(&t.r.sink) as _,
        clock: Arc::new(|| 1_764_633_600_000),
        seal: engine_requests::crypto::Seal::new(b"test-master-key"),
        connector: Arc::new(engine_requests::HttpConnector),
        discover: None,
    })
    .with_cleanup(Arc::clone(&store) as _)
    .with_delete_asks(store);
    (t, wishes)
}

fn item(t: &Test, kind: &str, title: &str) -> Id {
    let (kind, title) = (kind.to_owned(), title.to_owned());
    let hex: String =
        t.r.store
            .db()
            .read_blocking(move |c| {
                Ok(c.query_row(
                    "SELECT lower(hex(id)) FROM item WHERE kind = ?1 AND (?2 = '' OR title = ?2) ORDER BY id",
                    [kind, title],
                    |r| r.get(0),
                )
                .unwrap())
            })
            .unwrap();
    hex.parse().unwrap()
}

fn open() -> engine_requests::Sight {
    Arc::new(|_| Ok(Vec::new()))
}

fn wish(item: Id) -> engine_requests::NewDeleteAsk {
    engine_requests::NewDeleteAsk {
        item,
        seasons: Vec::new(),
        reason: None,
    }
}

#[tokio::test]
async fn music_asked_to_be_deleted_goes_through_lidarr_after_a_yes_to_its_files() {
    let (t, wishes) = whole_album().await;
    let (ann, see) = (user(&t.r, 5), open());
    for (kind, title, n) in [("track", "Song 2", 1), ("artist", "", 2)] {
        let it = item(&t, kind, title);
        let ask = wishes.ask_to_delete(&ann, wish(it), &see).await.unwrap();
        assert_eq!(ask.kind.as_str(), kind);
        // An app that does not know music does not hear of it.
        let list = |music| wishes.list_delete_asks(&t.r.admin, None, (false, music), (0, 9), &see);
        assert!(list(false).unwrap().0.iter().all(|x| !x.kind.is_music()));
        assert!(list(true).unwrap().0.iter().any(|x| x.id == ask.id));
        // Who asked does not see the files and cannot say yes.
        assert!(matches!(
            wishes.music_of_ask(&ann, ask.id, &see),
            Err(engine_domain::EngineError::Forbidden)
        ));
        assert!(wishes.claim_music(&ann, ask.id, &see).is_err());

        let title = wishes.music_of_ask(&t.r.admin, ask.id, &see).unwrap();
        let plan = t.r.music.delete_plan(&title).await.unwrap();
        assert_eq!(plan.files.len(), n);
        assert!(plan.files.iter().all(|f| f.goes && f.bytes > 0));
        let before = t.kept(7);
        assert!(
            t.r.music
                .delete_music(&title, "another list")
                .await
                .is_err()
        );
        assert_eq!(
            t.kept(7),
            before,
            "nothing goes without the list that was seen"
        );

        let (title, claim) = wishes.claim_music(&t.r.admin, ask.id, &see).unwrap();
        assert!(
            wishes.claim_music(&t.r.admin, ask.id, &see).is_err(),
            "one at a time"
        );
        t.w().log.clear();
        let gone =
            t.r.music
                .delete_music(&title, &plan.fingerprint)
                .await
                .unwrap();
        assert_eq!(gone.len(), n);
        assert!(!t.w().album(7).watched, "Lidarr does not fetch it again");
        let over = wishes
            .music_deleted(&t.r.admin, claim, &title, &gone, &see)
            .unwrap();
        assert_eq!(over.state.as_str(), "deleted");
        assert!(wishes.music_of_ask(&t.r.admin, ask.id, &see).is_err());
        if kind == "track" {
            assert_eq!(t.kept(7), [1, 3], "only the song");
        }
    }
    assert!(t.kept(7).is_empty());
}

#[tokio::test]
async fn music_lidarr_does_not_have_stays_and_closed_music_is_not_there() {
    let (t, wishes) = whole_album().await;
    let (ann, see) = (user(&t.r, 5), open());
    // Song 3 came from elsewhere.
    t.w().album(7).files.retain(|f| f.songs != [3]);
    let artist = item(&t, "artist", "");
    let closed: engine_requests::Sight = Arc::new(|ids| Ok(ids.to_vec()));
    assert!(
        wishes
            .ask_to_delete(&ann, wish(artist), &closed)
            .await
            .is_err()
    );
    assert!(wishes.delete_ask_of(&ann, artist, &closed).await.is_err());
    let ask = wishes
        .ask_to_delete(&ann, wish(artist), &see)
        .await
        .unwrap();
    assert!(wishes.music_of_ask(&t.r.admin, ask.id, &closed).is_err());
    assert!(
        wishes
            .list_delete_asks(&t.r.admin, None, (false, true), (0, 9), &closed)
            .unwrap()
            .0
            .is_empty()
    );

    let (title, claim) = wishes.claim_music(&t.r.admin, ask.id, &see).unwrap();
    let plan = t.r.music.delete_plan(&title).await.unwrap();
    let goes: Vec<_> = plan.files.iter().map(|f| (f.goes, f.why)).collect();
    assert_eq!(
        goes,
        [(true, None), (true, None), (false, Some("no_service"))]
    );
    // A file Lidarr refuses to delete is not gone.
    t.w().drop_fails = true;
    assert!(
        t.r.music
            .delete_music(&title, &plan.fingerprint)
            .await
            .unwrap()
            .is_empty()
    );
    t.w().drop_fails = false;
    let gone =
        t.r.music
            .delete_music(&title, &plan.fingerprint)
            .await
            .unwrap();
    assert_eq!(gone.len(), 2);
    let ask = wishes
        .music_deleted(&t.r.admin, claim, &title, &gone, &see)
        .unwrap();
    assert_eq!(ask.state.as_str(), "open", "one song is still here");
    // By hand, as with a film no service has: over only when it is really gone.
    assert!(wishes.delete_ask_done(&t.r.admin, ask.id, &see).is_err());
    let left = wishes.music_of_ask(&t.r.admin, ask.id, &see).unwrap();
    assert_eq!(left.files.len(), 1);
    let root = std::env::temp_dir().join(format!("swiftly-music-{}", ask.id));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("other"), "x").unwrap();
    let at = root.display();
    sql(
        &t.r,
        &format!("UPDATE library SET roots = '[\"{at}\"]'; UPDATE dir SET path = '{at}' || path;"),
    );
    let here = wishes.music_of_ask(&t.r.admin, ask.id, &see).unwrap();
    let file = here.files[0].path.clone();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    assert!(wishes.delete_ask_done(&t.r.admin, ask.id, &see).is_err());
    std::fs::remove_file(&file).unwrap();
    let done = wishes.delete_ask_done(&t.r.admin, ask.id, &see).unwrap();
    assert_eq!(done.state.as_str(), "deleted");
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- what an independent look found ----

/// Song 1 is asked for and its search runs; the album is known to Lidarr and empty.
async fn searching() -> Test {
    let t = world(&[(7, &[(70, &[1, 2, 3])])]);
    t.w().album(7).there = true;
    t.song(1);
    t.round().await;
    t
}

/// The download comes at last, with a better file of every song.
async fn it_comes(t: &Test) {
    t.w().queue.push(Load {
        id: "D".into(),
        album: 7,
        edition: edition(70, &[1, 2, 3]),
        stuck: false,
    });
    t.w().by_itself = vec!["D".into()];
    t.w().import();
    t.until_read().await;
}

#[tokio::test]
async fn a_song_somebody_puts_there_while_the_search_runs_stays() {
    // Seen by a look of ours, or put there and replaced between two looks.
    for looked in [true, false] {
        let t = searching().await;
        t.w().put(7, &[2], None);
        if looked {
            t.round().await;
            t.w().past.clear();
        }
        it_comes(&t).await;
        assert_eq!(t.kept(7), [1, 2], "looked: {looked}");
    }
}

#[tokio::test]
async fn a_song_somebody_liked_stays_also_as_another_file() {
    let (t, _) = attacked(|t| {
        put(
            &t.r,
            Path::new("/media/music/Radiohead/Old/Two.mp3"),
            2,
        );
        sql(&t.r, USER);
        sql(&t.r, "INSERT INTO user_item_data(user_id, content_key, is_favorite, updated_at) VALUES (x'02', 'Old-2-ck', 1, 0)");
    })
    .await;
    assert_eq!(t.kept(7), [1, 2]);
}

#[tokio::test]
async fn the_song_itself_stays_when_a_second_download_replaces_it_meanwhile() {
    for at_off in [true, false] {
        let (t, _) = attacked(|t| {
            t.w().meanwhile = Some((
                at_off,
                Box::new(|w| {
                    w.next_file += 1;
                    let id = w.next_file;
                    let f = w.album(7).files.iter_mut().find(|f| f.songs == [1]);
                    let f = f.unwrap();
                    (f.id, f.path) = (id, "/music/Radiohead/Album 7/One.flac".into());
                }),
            ));
        })
        .await;
        for _ in 0..3 {
            t.until_read().await;
        }
        assert!(t.w().meanwhile.is_none());
        assert_eq!(t.kept(7), [1], "at_off: {at_off}");
    }
}

/// A wish for the whole artist, and what an administrator sees of it.
async fn wished(
    t: &Test,
    wishes: &engine_requests::Requests,
    see: &engine_requests::Sight,
) -> engine_domain::delete_asks::MusicTitle {
    let artist = item(t, "artist", "");
    let ann = user(&t.r, 5);
    let ask = wishes.ask_to_delete(&ann, wish(artist), &open()).await;
    wishes
        .music_of_ask(&t.r.admin, ask.unwrap().id, see)
        .unwrap()
}

fn going(p: &engine_requests::MusicDeletePlan) -> usize {
    p.files.iter().filter(|f| f.goes).count()
}

#[tokio::test]
async fn a_file_lidarr_has_in_another_folder_stays() {
    let (t, wishes) = whole_album().await;
    let title = wished(&t, &wishes, &open()).await;
    let plan = || t.r.music.delete_plan(&title);
    assert_eq!(going(&plan().await.unwrap()), 3);
    // Same names, another size.
    t.w().album(7).files[0].size = 11;
    assert_eq!(going(&plan().await.unwrap()), 2);
    t.w().album(7).files[0].size = 10;
    // Same names and sizes, one of them written at another time.
    let lying = |late: i64| {
        let one = |(n, f): (usize, &engine_domain::delete_asks::MusicTitleFile)| {
            let written = std::fs::metadata(&f.path).unwrap().mtime();
            Lying {
                name: Some(f.path.file_name().unwrap().to_string_lossy().into_owned()),
                modified: Some(written - if n == 1 { late } else { 0 }),
            }
        };
        Some(title.files.iter().enumerate().map(one).collect())
    };
    t.w().lying = lying(0);
    assert_eq!(going(&plan().await.unwrap()), 3);
    t.w().lying = lying(3600);
    let other = plan().await.unwrap();
    assert_eq!(going(&other), 2);
    assert_eq!(other.files[1].why, Some("no_service"));
    t.w().lying = None;
    // Its folder has artists that are not in the library's.
    t.w().homes = (20..25)
        .map(|n| Home {
            number: Some(n),
            folder: Some(format!("/music/Other {n}")),
        })
        .collect();
    assert_eq!(going(&plan().await.unwrap()), 0);
}

#[tokio::test]
async fn a_file_replaced_after_the_preview_stays() {
    let (t, wishes) = whole_album().await;
    let title = wished(&t, &wishes, &open()).await;
    let seen = t.r.music.delete_plan(&title).await.unwrap().fingerprint;
    let at = title.files[0].path.clone();
    let other = at.with_extension("new");
    std::fs::write(&other, [1; 10]).unwrap();
    std::fs::rename(&other, &at).unwrap();
    let old = t.r.music.delete_music(&title, &seen).await;
    assert!(matches!(
        old,
        Err(engine_domain::EngineError::Conflict { .. })
    ));
    // And between the yes and the delete.
    let plan = t.r.music.delete_plan(&title).await.unwrap();
    let file = at.clone();
    t.w().meanwhile = Some((
        true,
        Box::new(move |_| {
            std::fs::write(&other, [2; 10]).unwrap();
            std::fs::rename(&other, &file).unwrap();
        }),
    ));
    let gone = t.r.music.delete_music(&title, &plan.fingerprint).await;
    assert_eq!(gone.unwrap().len(), 2);
    assert!(at.exists());
}

#[tokio::test]
async fn what_an_administrator_may_not_see_is_neither_named_nor_deleted() {
    let (t, wishes) = whole_album().await;
    let hidden = item(&t, "track", "Song 2");
    let see: engine_requests::Sight =
        Arc::new(move |ids| Ok(ids.iter().copied().filter(|i| *i == hidden).collect()));
    let title = wished(&t, &wishes, &see).await;
    let plan = t.r.music.delete_plan(&title).await.unwrap();
    assert!(plan.more, "the window says that something stays");
    assert!(plan.files.iter().all(|f| !f.path.contains("Song 2")));
    let gone = t.r.music.delete_music(&title, &plan.fingerprint).await;
    assert_eq!(gone.unwrap().len(), 2);
    assert_eq!(t.kept(7), [2]);
}

#[tokio::test]
async fn a_file_in_use_stays_and_what_goes_with_a_song_is_named() {
    let (t, wishes) = whole_album().await;
    let title = wished(&t, &wishes, &open()).await;
    std::fs::write(title.files[1].path.with_extension("lrc"), "la").unwrap();
    let held = engine_domain::in_use::InUse::new(&title.files[0].path);
    let plan = t.r.music.delete_plan(&title).await.unwrap();
    assert_eq!(plan.files[0].why, Some("in_use"));
    assert_eq!(plan.files[1].with, ["02 Song 2.lrc"]);
    drop(held);
    // It begins after the preview.
    let plan = t.r.music.delete_plan(&title).await.unwrap();
    let (at, held) = (title.files[0].path.clone(), Arc::new(Mutex::new(None)));
    let hold = Arc::clone(&held);
    t.w().meanwhile = Some((
        true,
        Box::new(move |_| {
            *hold.lock().unwrap() = Some(engine_domain::in_use::InUse::new(&at));
        }),
    ));
    let gone = t.r.music.delete_music(&title, &plan.fingerprint).await;
    assert_eq!(gone.unwrap().len(), 2);
    assert_eq!(t.kept(7), [1]);
}

/// Song 2 is being read and song 3 has lyrics; where the library begins is up to `library`.
async fn kept_with_library(library: impl FnOnce(&Path) -> PathBuf) -> Vec<u32> {
    let mut held = None;
    let (t, _) = attacked(|t| {
        // Lidarr's `/data/music` is `/media/music` here.
        let disk = Disk::new();
        let music = Disk(disk.0.join("music"));
        for n in 1..=4 {
            music.write(&format!("/music/Radiohead/Album 7/{n:02} Song {n}.flac"));
        }
        let album = music.0.join("Radiohead/Album 7");
        std::fs::write(album.join("03 Song 3.lrc"), "la").unwrap();
        held = Some((
            engine_domain::in_use::InUse::new(&album.join("02 Song 2.flac")),
            disk,
        ));
        roots(&t.r, &library(&music.0));
        t.w().disk = Some(music);
    })
    .await;
    t.kept(7)
}

#[tokio::test]
async fn beside_a_song_nothing_goes_that_is_read_right_now_or_has_lyrics() {
    assert_eq!(kept_with_library(Path::to_owned).await, [1, 2, 3]);
}

/// The library is `/media`, the music lies in `/media/music`, and Lidarr calls that folder `/music`.
#[tokio::test]
async fn a_library_above_the_folder_of_lidarr_protects_the_same_files() {
    let above = |music: &Path| music.parent().unwrap().to_owned();
    assert_eq!(kept_with_library(above).await, [1, 2, 3]);
}

/// Nobody can look at a file that is nowhere: a disk that is not there, or a folder of another name.
#[tokio::test]
async fn beside_a_song_nothing_goes_that_is_not_found_on_the_disk() {
    let gone = |_: &Path| PathBuf::from("/nowhere/at/all");
    assert_eq!(kept_with_library(gone).await, [1, 2, 3, 4]);
}

/// What lies beside a song goes with it, so nobody may delete it unseen.
#[tokio::test]
async fn a_song_in_a_folder_nobody_can_read_stays_and_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let (t, wishes) = whole_album().await;
    let title = wished(&t, &wishes, &open()).await;
    let album = title.files[0].path.parent().unwrap().to_owned();
    let mode = |m| std::fs::set_permissions(&album, std::fs::Permissions::from_mode(m)).unwrap();
    // The files can be opened by name, only the list of the folder is closed.
    mode(0o311);
    let closed = std::fs::read_dir(&album).is_err();
    let plan = t.r.music.delete_plan(&title).await;
    mode(0o755);
    assert!(closed, "this test can not run as root");
    let plan = plan.unwrap();
    assert!(
        plan.files
            .iter()
            .all(|f| !f.goes && f.why == Some("unreadable"))
    );
    // It can be read again.
    assert_eq!(going(&t.r.music.delete_plan(&title).await.unwrap()), 3);
}
