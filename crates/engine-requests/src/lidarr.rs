//! Lidarr v1 client for music requests. Same transport rules as Radarr and Sonarr (one origin,
//! no redirects, capped answers); the album and artist are found by their MusicBrainz id, which
//! Lidarr calls `foreignAlbumId` (a release group) and `foreignArtistId`.

use engine_domain::music_requests::{
    MusicAlbumHit, MusicArtistDetail, MusicArtistHit, MusicSearchResult,
};
use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method, Url};

use crate::arr::tagging::ARTISTS;
use crate::arr::{
    ArrError, ArrHttp, ArrStatus, DiskRow, Fut, Home, Lying, Named, RootFolder, parse_named,
    parse_root_folders, parse_status, s, unix_of,
};
use crate::net::{ArrTransport, parse_base_url};
use crate::song::{SongFile, SongWanted};

mod alone;
mod one_song;
pub use alone::{AlbumFile, AlbumNow, Pinned, SongOn, SongPast, SongPin, find_song};
pub use one_song::TakeSong;

/// Values Lidarr accepts for `addOptions.monitor` of an artist.
pub const MONITOR_OPTIONS: [&str; 7] = [
    "all", "future", "missing", "existing", "latest", "first", "none",
];
/// Values Lidarr accepts for `monitorNewItems`.
pub const MONITOR_NEW_OPTIONS: [&str; 3] = ["all", "new", "none"];

/// Whether an artist request switches on what the artist has, by the setting for `addOptions.monitor`.
pub(crate) fn wants_albums(monitor: &str) -> bool {
    matches!(monitor, "all" | "missing")
}

fn ids(rows: &[Value]) -> Vec<i64> {
    rows.iter().filter_map(|a| a.get("id")?.as_i64()).collect()
}

/// The clocks of Lidarr and of the engine may be so far apart.
const CLOCKS_MS: i64 = 60_000;

/// Where an album or artist stands in Lidarr: its id and how many of its tracks have a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LidarrProgress {
    pub id: i64,
    pub files: u32,
    pub tracks: u32,
}

impl LidarrProgress {
    /// Every known track has a file.
    pub fn complete(&self) -> bool {
        self.tracks > 0 && self.files >= self.tracks
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddAlbum {
    /// MusicBrainz release group id.
    pub mbid: String,
    pub quality_profile_id: i64,
    pub metadata_profile_id: i64,
    pub root_folder: String,
    /// See [`Settle::asked`].
    pub asked: Vec<String>,
    /// We told Lidarr to add it before and heard no answer, and whether its artist was to come along: when it is there
    /// now, we brought it.
    pub begun: Option<bool>,
    /// It is looked for at once. `false`: the song may be here already, that is looked at first.
    pub search: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddArtist {
    /// MusicBrainz artist id.
    pub mbid: String,
    pub quality_profile_id: i64,
    pub metadata_profile_id: i64,
    pub root_folder: String,
    pub monitor: String,
    pub monitor_new_items: String,
    /// As in [`AddAlbum`].
    pub begun: bool,
}

/// What Lidarr did with an album request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlbumSent {
    /// Lidarr's id of the album.
    pub id: i64,
    /// The search it started for us; what this command grabbed is ours, nothing else.
    pub search: Option<i64>,
    /// The album was not watched before: we switched it on (or brought it in).
    pub switched_on: bool,
}

/// What Lidarr did with an artist request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSent {
    /// Lidarr's id of the artist.
    pub id: i64,
    /// The albums we switched on; `None`: the artist was not there before, so all of them.
    pub albums: Option<Vec<i64>>,
}

/// An artist we switched on (or brought in), and what to go back to. Without that Lidarr turns down
/// everything that comes out later: "Artist is not monitored".
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtistOn {
    /// The albums that were watched already although the artist was off.
    #[serde(default)]
    pub before: Vec<i64>,
    /// What it did with new albums, when we changed that.
    #[serde(default)]
    pub new_items: Option<String>,
    /// It came in with the request.
    #[serde(default)]
    pub brought: bool,
}

impl ArtistOn {
    pub fn brought() -> Self {
        ArtistOn {
            brought: true,
            ..ArtistOn::default()
        }
    }

    /// The artist we switched on is off again, and stands as in `now`. A refresh that runs over it writes back all it read
    /// before; who switches it off by hand leaves what we changed with it, and an artist we brought was never off before.
    fn by_hand(&self, now: &ArtistOn) -> bool {
        self.brought || (self.new_items.is_some() && now.new_items.is_none())
    }
}

/// Where an [`Opening`] stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Step {
    /// It is switched on now.
    #[default]
    On,
    /// It is told to Lidarr now, which has no number for it yet. The answer may get lost.
    Coming { artist_too: bool },
    /// Lidarr did not take it.
    Refused,
}

/// What we are about to switch on in Lidarr.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opening {
    pub step: Step,
    /// Lidarr's id of the artist.
    pub artist: i64,
    /// The album of an album request; 0 for a whole artist.
    pub album: i64,
    /// The albums that were not watched before.
    pub albums: Vec<i64>,
    /// `None`: the artist is on already.
    pub artist_on: Option<ArtistOn>,
}

/// A request whose artist and albums have to be on in Lidarr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settle {
    /// Lidarr's id of the artist; `None`: an older version sent the album and left the artist off.
    pub artist: Option<i64>,
    /// The album of an album request; 0 for a whole artist.
    pub album: i64,
    /// The MusicBrainz id of the request.
    pub mbid: String,
    pub albums: Vec<i64>,
    /// An album of an older version: when it was asked for (Unix ms). Only an artist Lidarr has since then came with it;
    /// one from before was switched off by the owner and stays off. `None`: it did not come with it for sure.
    pub since: Option<i64>,
    /// How the artist stood before a request switched it on; `None`: none did, it was on.
    pub was: Option<ArtistOn>,
    /// The MusicBrainz ids somebody asked for here. An artist that is off stays off while Lidarr has another album of it
    /// marked as watched: with the artist on, that one would be fetched too.
    pub asked: Vec<String>,
}

/// Told before anything is switched on or added. `false`: it could not be written down, then nothing is.
/// A new artist and album are told once more right after they came in, there is no number before.
pub type Opens = std::sync::Arc<dyn Fn(&Opening) -> bool + Send + Sync>;

/// An artist request that nobody wants any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistStop {
    /// Lidarr's id of the artist, and the MusicBrainz id it must still carry.
    pub id: i64,
    pub mbid: String,
    /// As in [`ArtistSent`].
    pub albums: Option<Vec<i64>>,
    /// Albums other requests still wait for.
    pub keep: Vec<i64>,
    /// Switch the artist off again, because we switched it on.
    pub artist_off: Option<ArtistOn>,
}

/// A request's part in Lidarr that nobody wants any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumStop {
    /// Lidarr's id of the album, and the MusicBrainz id it must still carry.
    pub id: i64,
    pub mbid: String,
    /// The download ids our own search brought.
    pub downloads: Vec<String>,
    /// Artists others asked for as a whole: an album of one of them goes on.
    pub artists: Vec<i64>,
    /// Stop watching the album, because we switched it on.
    pub unwatch: bool,
    /// Switch its artist off again, because we switched it on: Lidarr's id of the artist.
    pub artist_off: Option<(i64, ArtistOn)>,
}

/// A row of Lidarr's queue: what is on its way for whom.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Queued {
    pub artist: i64,
    pub album: i64,
    /// The number of the row.
    pub row: i64,
    pub download: String,
    /// The name it was found under.
    pub name: String,
    /// It is loaded, but Lidarr did not take it and waits for somebody: why, in its words.
    pub stuck: Option<String>,
}

/// What the music requests need from Lidarr.
pub trait LidarrApi: Send + Sync {
    fn status(&self) -> Fut<'_, ArrStatus>;
    fn quality_profiles(&self) -> Fut<'_, Vec<Named>>;
    fn metadata_profiles(&self) -> Fut<'_, Vec<Named>>;
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>>;
    /// Adds the album (and its artist, with no other album watched) and starts the search.
    /// Returns the Lidarr album id; an album Lidarr has already is monitored and searched again.
    fn add_album(&self, a: &AddAlbum) -> Fut<'_, AlbumSent>;
    /// [`LidarrApi::add_album`]; `opens` hears what is switched on, so that a call that fails
    /// later does not lose it.
    fn add_album_told(&self, a: &AddAlbum, opens: Opens) -> Fut<'_, AlbumSent> {
        let _ = opens;
        self.add_album(a)
    }
    /// Looks whether what was switched on is on still, and switches it on once more if not: a
    /// refresh of everything that ran meanwhile writes back what it read before. `false`: look
    /// again later.
    fn settle(&self, _a: &Settle, _opens: Opens) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Does Lidarr refresh or scan this artist now, alone or with others?
    fn refreshing(&self, _artist: i64) -> Fut<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// The download ids our own search (a command id) grabbed for the album; `None` while it
    /// still runs. A search Lidarr no longer knows brought nothing that could be proven ours.
    fn own_grabs(&self, album: i64, search: i64) -> Fut<'_, Option<Vec<String>>>;
    /// Ends our own downloads that still run. Finished ones, downloads that also bring another
    /// album, and an id that belongs to another album by now are left alone. `false`: Lidarr
    /// does not list a download (yet: it looks at its download client once a minute).
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool>;
    /// Adds the artist and starts the search. Of an artist Lidarr has already, the albums it does
    /// not watch are switched on when the admin wants whole artists (`monitor` all or missing).
    /// `opens` hears of them first, so that a call that fails later does not lose them.
    fn add_artist(&self, a: &AddArtist, opens: Opens) -> Fut<'_, ArtistSent>;
    /// Stops watching the albums we switched on and ends their running downloads; whole files
    /// stay. `false`: Lidarr still works on the artist, so it has to be told again.
    fn stop_artist(&self, a: &ArtistStop) -> Fut<'_, bool>;
    /// `None`: Lidarr does not have it.
    fn album_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>>;
    fn artist_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>>;
    /// Lidarr's numbers of an album (0 for a whole artist) and its artist; `None`: Lidarr does not have it.
    fn numbers(&self, _mbid: &str, _whole: bool) -> Fut<'_, Option<(i64, i64)>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The wide picture Lidarr keeps of an artist it has. `None`: it does not have the artist, or no such picture.
    fn artist_wide(&self, _mbid: &str) -> Fut<'_, Option<Vec<u8>>> {
        Box::pin(async { Ok(None) })
    }
    /// The paths of an album's files, as Lidarr sees them.
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>>;
    /// Everything in Lidarr's queue that belongs to an artist or album.
    fn queued(&self) -> Fut<'_, Vec<Queued>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The song of an album that is a single, and the places Lidarr has for it. `None`: it is no single.
    fn song_wanted(&self, _album: i64) -> Fut<'_, Option<SongWanted>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The MusicBrainz recording of a single's song, once it has its file and is the only one that has.
    fn song_there(&self, _album: i64) -> Fut<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    /// The music files of a finished download.
    fn song_files(&self, _download: &str) -> Fut<'_, Vec<SongFile>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The songs of an artist Lidarr has already.
    fn songs_held(&self, _artist: i64) -> Fut<'_, Vec<SongFile>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The path of the file at a place for a song, and its recording (empty: nobody knows). `None`: it has none.
    fn song_at(&self, _release: i64, _track: i64) -> Fut<'_, Option<(String, String)>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Puts one file of a finished download in the place of a song that has none, and replaces nothing. `false`: Lidarr
    /// did not do it.
    fn take_song(&self, _t: &TakeSong) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Takes a download nobody can use out of Lidarr and its download client, by the number of its row. `never`: Lidarr
    /// is not to load this one again.
    fn turn_down(&self, _row: i64, _never: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// An album with the edition Lidarr goes by and every file it has of it.
    fn album_now(&self, _album: i64) -> Fut<'_, AlbumNow> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The smallest official edition of an album with the song becomes the only one Lidarr takes. `None`: none has it, and
    /// nothing was changed.
    fn pin_song(&self, _album: i64, _p: &SongPin) -> Fut<'_, Option<Pinned>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Somebody wants the whole album: every edition is right again, and Lidarr goes by `release` as before the pin.
    fn any_release(&self, _mbid: &str, _release: i64) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The number of each imported file of an album and the id of the download it came from.
    fn file_downloads(&self, _album: i64) -> Fut<'_, Vec<(i64, String)>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The downloads Lidarr took for an album by itself after the event with this number, only because it watches it.
    fn watch_grabs(&self, _album: i64, _after: i64) -> Fut<'_, Vec<String>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The number of the last event of an album in Lidarr's history. `None`: it does not tell.
    fn last_event(&self, _album: i64) -> Fut<'_, Option<i64>> {
        Box::pin(async { Ok(None) })
    }
    /// Every file a song of the album ever had.
    fn songs_past(&self, _album: i64) -> Fut<'_, Vec<SongPast>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The disks Lidarr sees, the folders of its artists with files, and what lies in one folder (`None`: it does not tell).
    fn disks(&self) -> Fut<'_, Vec<DiskRow>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn lying(&self, _folder: &str) -> Fut<'_, Option<Vec<Lying>>> {
        Box::pin(async { Ok(None) })
    }
    /// Deletes one file of an album, if its number still names this path there. `false`: it does not. Who may call this is a
    /// list of its own (`tests/it/one_place.rs`).
    fn drop_file(&self, _album: i64, _file: i64, _path: &str) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Whether `drop_file` does anything here: a request for a song says from the start what comes with it.
    fn drops_files(&self) -> bool {
        false
    }
    /// Stops watching one album. `false`: it is still on.
    fn unwatch(&self, _album: i64) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Is an album without a download no reason to worry? It has files, or it is not out on
    /// `today` (`2026-12-30`).
    fn not_stuck(&self, _album: i64, _today: &str) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Searches once more for an album that is watched already; its number must still carry the MusicBrainz id. Answers the
    /// id of the search.
    fn search_album(&self, _album: i64, _mbid: &str) -> Fut<'_, Option<i64>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The tags an artist wears, by Lidarr's number. `None`: it does not have the artist.
    fn artist_tags(&self, _artist: i64) -> Fut<'_, Option<Vec<i64>>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The id of the tag `label`, created when Lidarr has none.
    fn make_tag<'a>(&'a self, _label: &'a str) -> Fut<'a, i64> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Puts one tag on an artist or takes it off; nothing else of it changes.
    fn tag_artist(&self, _artist: i64, _tag: i64, _on: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Artists and albums by free text, from the catalogue Lidarr itself looks in. Changes nothing.
    fn search(&self, _text: &str) -> Fut<'_, MusicSearchResult> {
        Box::pin(async { Err(ArrError::NotFound) })
    }
    /// One album by its MusicBrainz id, without its songs.
    fn album_facts(&self, _mbid: &str) -> Fut<'_, Option<MusicAlbumHit>> {
        Box::pin(async { Err(ArrError::NotFound) })
    }
    /// The artist with the albums Lidarr keeps of them, without asking its catalogue: quick, and only
    /// the kinds its profile lets in. `None`: they are not in this Lidarr.
    fn artist_kept(&self, _mbid: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        Box::pin(async { Ok(None) })
    }
    /// An artist with the albums Lidarr finds under the name: the best known, seldom all.
    fn artist_facts(&self, _mbid: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        Box::pin(async { Err(ArrError::NotFound) })
    }
}

pub trait LidarrConnector: Send + Sync {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn LidarrApi>, ArrError>;
}

pub struct HttpLidarrConnector;

impl LidarrConnector for HttpLidarrConnector {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn LidarrApi>, ArrError> {
        let base = parse_base_url(url).map_err(ArrError::Invalid)?;
        let t = ArrTransport::new(&base).map_err(|_| ArrError::Network("no HTTP client".into()))?;
        Ok(Box::new(LidarrClient::new(t, base, key)))
    }
}

/// Lidarr answers, but is not through with the artist we just added.
const BUSY: &str = "Lidarr is still busy with the new artist.";
/// What people read then.
pub const BUSY_TEXT: &str = "Lidarr ist gerade beschäftigt. Es geht gleich weiter.";

/// The error of a Lidarr that answers and is only busy.
pub fn busy() -> ArrError {
    ArrError::Network(BUSY.into())
}

/// The sentence an admin sees for a failed Lidarr call.
pub fn user_text(e: &ArrError) -> String {
    match e {
        e if *e == busy() => BUSY_TEXT.into(),
        ArrError::NotFound => "Unter dieser Adresse antwortet kein Lidarr.".into(),
        ArrError::Parse => "Die Antwort passt nicht zu Lidarr. Stimmt die Adresse?".into(),
        o => o.user_text(),
    }
}

pub struct LidarrClient<T> {
    h: ArrHttp<T>,
}

fn is_mbid(t: &str) -> bool {
    t.len() == 36
        && t.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// An artist as Lidarr writes one; without a usable id it is no hit.
fn artist_hit(v: &Value) -> Option<MusicArtistHit> {
    Some(MusicArtistHit {
        mbid: s(v, "foreignArtistId")
            .filter(|i| is_mbid(i))?
            .to_ascii_lowercase(),
        name: s(v, "artistName").filter(|n| !n.is_empty())?,
        disambiguation: s(v, "disambiguation").filter(|t| !t.is_empty()),
        country: None,
    })
}

/// An album as Lidarr writes one, its artist inside. The year 1 stands for "no date".
fn album_hit(v: &Value) -> Option<MusicAlbumHit> {
    let mbid = s(v, "foreignAlbumId")
        .filter(|i| is_mbid(i))?
        .to_ascii_lowercase();
    let artist = v.get("artist").and_then(artist_hit);
    let day = s(v, "releaseDate")
        .and_then(|d| d.get(..10).and_then(engine_domain::requests::iso_date))
        .filter(|d| !d.starts_with("0001"));
    Some(MusicAlbumHit {
        cover_url: format!("/swiftly/v1/music/cover/release-group/{mbid}"),
        mbid,
        title: s(v, "title").filter(|t| !t.is_empty())?,
        artist: artist.as_ref().map(|a| a.name.clone()),
        artist_mbid: artist.map(|a| a.mbid),
        primary_type: s(v, "albumType").filter(|t| !t.is_empty()),
        secondary_types: v
            .get("secondaryTypes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect(),
        year: day.as_deref().and_then(|d| d.get(..4)?.parse().ok()),
        release_date: day,
    })
}

/// The `records` of a paged answer.
fn records(v: &Value) -> Result<&Vec<Value>, ArrError> {
    v.get("records")
        .and_then(Value::as_array)
        .ok_or(ArrError::Parse)
}

/// Sort key of a UTC time as Lidarr writes it (`2026-12-25T10:00:00Z`, with or without a
/// fraction of any length).
fn moment(t: &str) -> (&str, &str) {
    let t = t.trim_end_matches('Z');
    t.split_once('.').unwrap_or((t, ""))
}

/// The artists of a refresh or a folder scan that is not over; an empty list means all of them.
fn at_work(cmds: &Value) -> Vec<Vec<i64>> {
    cmds.as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            s(c, "name").is_some_and(|n| n == "RefreshArtist" || n == "RescanFolders")
                && s(c, "status").is_some_and(|t| t == "queued" || t == "started")
        })
        .map(|c| {
            let l = c.get("body").and_then(|b| b.get("artistIds"));
            let l = l.and_then(Value::as_array).into_iter().flatten();
            l.filter_map(Value::as_i64).collect()
        })
        .collect()
}

fn stat(v: &Value, k: &str) -> u32 {
    v.get("statistics")
        .and_then(|x| x.get(k))
        .and_then(Value::as_u64)
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn progress_of(v: &Value) -> Option<LidarrProgress> {
    Some(LidarrProgress {
        id: v.get("id").and_then(Value::as_i64).filter(|i| *i > 0)?,
        files: stat(v, "trackFileCount"),
        tracks: stat(v, "totalTrackCount").max(stat(v, "trackCount")),
    })
}

impl<T: HttpTransport> LidarrClient<T> {
    pub fn new(t: T, base: Url, key: &str) -> Self {
        LidarrClient {
            h: ArrHttp {
                t,
                base,
                key: key.to_owned(),
                api: "v1",
            },
        }
    }

    pub fn transport(&self) -> &T {
        &self.h.t
    }

    fn check(mbid: &str) -> Result<(), ArrError> {
        if is_mbid(mbid) {
            Ok(())
        } else {
            Err(ArrError::Invalid("That is not a MusicBrainz id.".into()))
        }
    }

    /// Starts a command; answers its id.
    async fn command(&self, body: Value) -> Result<Option<i64>, ArrError> {
        let made = self
            .h
            .call(Method::Post, "/command", &[], Some(&body))
            .await?;
        Ok(made.get("id").and_then(Value::as_i64))
    }

    /// Adds something new. It is written down first, so that a lost answer does not make it somebody else's.
    async fn bring_in(
        &self,
        path: &str,
        body: &Value,
        opens: &Opens,
        artist_too: bool,
        begun: bool,
    ) -> Result<Value, ArrError> {
        let say = |step| {
            opens(&Opening {
                step,
                ..Opening::default()
            })
        };
        if !say(Step::Coming { artist_too }) {
            return Err(ArrError::Network("It could not be written down.".into()));
        }
        match self.h.call(Method::Post, path, &[], Some(body)).await {
            // It takes what we told it before just now.
            Err(ArrError::Http(400, m)) if begun && m.contains("already been added") => Err(busy()),
            Err(e) => {
                if matches!(
                    e,
                    ArrError::Http(400..=499, _)
                        | ArrError::Unauthorized
                        | ArrError::NotFound
                        | ArrError::Redirected
                ) {
                    say(Step::Refused);
                }
                Err(e)
            }
            made => made,
        }
    }

    async fn do_numbers(&self, mbid: String, whole: bool) -> Result<Option<(i64, i64)>, ArrError> {
        Self::check(&mbid)?;
        let (path, query, field) = if whole {
            ("/artist", "mbId", "foreignArtistId")
        } else {
            ("/album", "foreignAlbumId", "foreignAlbumId")
        };
        let v = self.h.get(path, &[(query, &mbid)]).await?;
        let mut rows = v.as_array().ok_or(ArrError::Parse)?.iter();
        let row = rows.find(|a| s(a, field).is_some_and(|f| f.eq_ignore_ascii_case(&mbid)));
        let number = |k: &str| row?.get(k)?.as_i64();
        Ok(if whole {
            number("id").map(|artist| (0, artist))
        } else {
            number("id").zip(number("artistId"))
        })
    }

    /// Only from Lidarr's own folder: the addresses it names for its pictures lead to other hosts and are not followed.
    async fn do_artist_wide(&self, mbid: String) -> Result<Option<Vec<u8>>, ArrError> {
        // An artist Lidarr only knows from its catalogue has the number 0.
        let Some((_, artist)) = self
            .do_numbers(mbid, true)
            .await?
            .filter(|(_, artist)| *artist > 0)
        else {
            return Ok(None);
        };
        for kind in ["fanart", "banner"] {
            let path = format!("/mediacover/artist/{artist}/{kind}.jpg");
            if let Some(b) = self.h.file(&path).await? {
                return Ok(Some(b));
            }
        }
        Ok(None)
    }

    async fn do_own_grabs(&self, album: i64, search: i64) -> Result<Option<Vec<String>>, ArrError> {
        let cmd = match self.h.get(&format!("/command/{search}"), &[]).await {
            Ok(c) => c,
            Err(ArrError::NotFound) => return Ok(Some(Vec::new())),
            Err(e) => return Err(e),
        };
        if s(&cmd, "status").is_some_and(|t| t == "queued" || t == "started") {
            return Ok(None);
        }
        // Lidarr reset since: the number may name any other command.
        let ours = cmd
            .get("body")
            .and_then(|b| b.get("albumIds"))
            .and_then(Value::as_array)
            .is_some_and(|l| l.len() == 1 && l[0].as_i64() == Some(album));
        let (Some(from), Some(to), true) = (s(&cmd, "started"), s(&cmd, "ended"), ours) else {
            return Ok(Some(Vec::new()));
        };
        let album_id = album.to_string();
        let v = self
            .h
            .get(
                "/history",
                &[
                    ("page", "1"),
                    ("pageSize", "200"),
                    ("sortKey", "date"),
                    ("sortDirection", "descending"),
                    ("albumId", &album_id),
                    ("eventType", "1"),
                ],
            )
            .await?;
        let mut out: Vec<String> = records(&v)?
            .iter()
            .filter(|r| {
                s(r, "eventType").is_some_and(|t| t.eq_ignore_ascii_case("grabbed"))
                    && r.get("albumId").and_then(Value::as_i64) == Some(album)
                    && s(r, "date")
                        .is_some_and(|d| moment(&from) <= moment(&d) && moment(&d) <= moment(&to))
            })
            .filter_map(|r| s(r, "downloadId").filter(|d| !d.is_empty()))
            .collect();
        out.sort();
        out.dedup();
        Ok(Some(out))
    }

    async fn do_stop_album(&self, a: &AlbumStop) -> Result<bool, ArrError> {
        // After a reset of Lidarr the number may belong to another album.
        let same = match self.h.get(&format!("/album/{}", a.id), &[]).await {
            Ok(v) => {
                s(&v, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid))
                    && !v
                        .get("artistId")
                        .and_then(Value::as_i64)
                        .is_some_and(|i| a.artists.contains(&i))
            }
            Err(ArrError::NotFound) => false,
            Err(e) => return Err(e),
        };
        if !same {
            return Ok(true);
        }
        if a.unwatch {
            self.h
                .call(
                    Method::Put,
                    "/album/monitor",
                    &[],
                    Some(&json!({"albumIds": [a.id], "monitored": false})),
                )
                .await?;
        }
        if let Some((artist, was)) = &a.artist_off {
            self.rest_artist(*artist, was).await?;
        }
        if a.downloads.is_empty() {
            return Ok(true);
        }
        let q = self
            .h
            .get(
                "/queue",
                &[
                    ("page", "1"),
                    ("pageSize", "1000"),
                    ("includeUnknownArtistItems", "true"),
                ],
            )
            .await?;
        let all = records(&q)?;
        let mut listed = true;
        for d in &a.downloads {
            let mine: Vec<&Value> = all
                .iter()
                .filter(|r| s(r, "downloadId").as_ref() == Some(d))
                .collect();
            let only_ours = mine
                .iter()
                .all(|r| r.get("albumId").and_then(Value::as_i64) == Some(a.id));
            let running = mine.iter().all(|r| {
                !s(r, "status").is_some_and(|t| t.eq_ignore_ascii_case("completed"))
                    && s(r, "trackedDownloadState")
                        .is_none_or(|t| t.eq_ignore_ascii_case("downloading"))
            });
            let Some(id) = mine.first().and_then(|r| r.get("id")?.as_i64()) else {
                listed = false;
                continue;
            };
            if !only_ours || !running {
                continue;
            }
            self.end_download(id, false).await?;
        }
        Ok(listed)
    }

    async fn do_add_album(&self, a: &AddAlbum, opens: Opens) -> Result<AlbumSent, ArrError> {
        Self::check(&a.mbid)?;
        let term = format!("lidarr:{}", a.mbid);
        let found = self.h.get("/album/lookup", &[("term", &term)]).await?;
        // Anything but a list is not Lidarr's answer, and says nothing about the album.
        let hits = found.as_array().ok_or(ArrError::Parse)?;
        let this =
            |x: &&Value| s(x, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid));
        let mut album = hits
            .iter()
            .find(this)
            .or_else(|| hits.first())
            .cloned()
            .ok_or_else(|| ArrError::Invalid("Lidarr does not know this album.".into()))?;
        let number = |v: Option<&Value>| v.and_then(Value::as_i64).filter(|i| *i > 0);
        let have = number(album.get("id"));
        let watched = album.get("monitored").and_then(Value::as_bool) == Some(true);
        // Lidarr puts its own artist into the answer when it has it.
        let known = number(album.get("artist").and_then(|x| x.get("id")));
        // There already, but by a call of ours whose answer got lost.
        let switched_on = have.is_none() || !watched || a.begun.is_some();
        let brought = a.begun == Some(true) || (have.is_none() && known.is_none());
        let (id, artist) = if let Some(id) = have {
            (id, known.or_else(|| number(album.get("artistId"))))
        } else {
            // The way Lidarr's import lists add an album: the artist comes in switched on and this
            // album is the only one it watches. `monitor: none` would switch the artist off, and
            // then Lidarr turns down everything it finds later. A Lidarr that does not know the
            // list watches with `existing` only what has files, never the whole artist.
            let own = s(&album, "foreignAlbumId").unwrap_or_else(|| a.mbid.clone());
            album["monitored"] = json!(true);
            album["addOptions"] = json!({"addType": "automatic", "searchForNewAlbum": false});
            let artist = album
                .get_mut("artist")
                .filter(|x| x.is_object())
                .ok_or(ArrError::Parse)?;
            artist["qualityProfileId"] = json!(a.quality_profile_id);
            artist["metadataProfileId"] = json!(a.metadata_profile_id);
            artist["rootFolderPath"] = json!(a.root_folder);
            artist["monitored"] = json!(true);
            // Whatever the admin chose for whole artists: only this album was asked for.
            artist["monitorNewItems"] = json!("none");
            artist["addOptions"] = json!({
                "monitor": "existing", "albumsToMonitor": [own], "searchForMissingAlbums": false
            });
            let made = self
                .bring_in("/album", &album, &opens, brought, a.begun.is_some())
                .await?;
            let id = number(made.get("id")).ok_or(ArrError::Parse)?;
            (id, known.or_else(|| number(made.get("artistId"))))
        };
        if let Some(artist) = artist {
            let artist_on = if brought {
                Some(ArtistOn::brought())
            } else {
                let mut on = self.artist_if_off(artist, &a.asked).await?;
                if let Some(on) = on.as_mut().filter(|_| switched_on) {
                    on.before.retain(|i| *i != id);
                }
                on
            };
            let albums = if switched_on { vec![id] } else { Vec::new() };
            self.open(
                &opens,
                &Opening {
                    step: Step::On,
                    artist,
                    album: id,
                    albums,
                    artist_on,
                },
                brought,
            )
            .await?;
            if brought {
                self.wait_for_artist(artist).await?;
            }
        }
        self.watch_for_sure(id).await?;
        if let Some(artist) = artist.filter(|_| brought) {
            // The folder scan is over: what stands now stays.
            let v = self.h.get(&format!("/artist/{artist}"), &[]).await?;
            if v.get("monitored").and_then(Value::as_bool) == Some(false) {
                self.artist_on(artist, false).await?;
            }
        }
        let search = if a.search {
            self.wait_for_songs(id).await;
            self.command(json!({"name": "AlbumSearch", "albumIds": [id]}))
                .await?
        } else {
            None
        };
        Ok(AlbumSent {
            id,
            search,
            switched_on,
        })
    }

    /// Tells what comes on, then switches an artist on that was there and off.
    async fn open(&self, opens: &Opens, o: &Opening, brought: bool) -> Result<(), ArrError> {
        if !opens(o) {
            return Err(ArrError::Network("It could not be written down.".into()));
        }
        if o.artist_on.is_some() && !brought {
            self.artist_on(o.artist, o.album == 0).await?;
        }
        Ok(())
    }

    /// Whether Lidarr has the artist only since then. Two clocks may differ by a little.
    async fn came_since(&self, artist: i64, since: Option<i64>) -> Result<bool, ArrError> {
        let Some(since) = since else {
            return Ok(false);
        };
        let v = self.h.get(&format!("/artist/{artist}"), &[]).await?;
        let added = s(&v, "added").as_deref().and_then(unix_of);
        Ok(added.is_some_and(|t| t * 1000 + CLOCKS_MS >= since))
    }

    /// `None`: the artist is on, or has to stay off. Else what stands there now, to go back to.
    async fn artist_if_off(
        &self,
        artist: i64,
        asked: &[String],
    ) -> Result<Option<ArtistOn>, ArrError> {
        let v = self.h.get(&format!("/artist/{artist}"), &[]).await?;
        if v.get("monitored").and_then(Value::as_bool) != Some(false) {
            return Ok(None);
        }
        let ours = |v: &Value, k: &str| {
            s(v, k).is_some_and(|id| asked.iter().any(|a| a.eq_ignore_ascii_case(&id)))
        };
        let watched = self.album_rows(artist, true).await?;
        if !ours(&v, "foreignArtistId") && !watched.iter().all(|a| ours(a, "foreignAlbumId")) {
            return Ok(None);
        }
        Ok(Some(ArtistOn {
            before: ids(&watched),
            new_items: s(&v, "monitorNewItems").filter(|n| n != "none"),
            brought: false,
        }))
    }

    /// Switches an artist on. For single albums what comes out later stays off.
    async fn artist_on(&self, artist: i64, whole: bool) -> Result<(), ArrError> {
        let mut body = json!({"artistIds": [artist], "monitored": true});
        if !whole {
            body["monitorNewItems"] = json!("none");
        }
        self.h
            .call(Method::Put, "/artist/editor", &[], Some(&body))
            .await
            .map(|_| ())
    }

    /// Switches an artist off again that we switched on, unless somebody watches more of it by now.
    async fn rest_artist(&self, artist: i64, was: &ArtistOn) -> Result<(), ArrError> {
        let now = self.albums_of(artist, true).await?;
        if now.iter().any(|i| !was.before.contains(i)) {
            return Ok(());
        }
        let mut body = json!({"artistIds": [artist], "monitored": false});
        if let Some(n) = &was.new_items {
            body["monitorNewItems"] = json!(n);
        }
        self.h
            .call(Method::Put, "/artist/editor", &[], Some(&body))
            .await
            .map(|_| ())
    }

    async fn do_refreshing(&self, artist: i64) -> Result<bool, ArrError> {
        let work = at_work(&self.h.get("/command", &[]).await?);
        Ok(work.iter().any(|l| l.is_empty() || l.contains(&artist)))
    }

    async fn do_settle(&self, a: &Settle, opens: Opens) -> Result<bool, ArrError> {
        // After a reset of Lidarr the numbers may belong to something else.
        let (path, field) = match (a.album, a.artist) {
            (0, Some(artist)) => (format!("/artist/{artist}"), "foreignArtistId"),
            (album, _) => (format!("/album/{album}"), "foreignAlbumId"),
        };
        let v = self.h.get(&path, &[]).await?;
        if !s(&v, field).is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid)) {
            return Err(ArrError::NotFound);
        }
        let artist = a
            .artist
            .or_else(|| v.get("artistId").and_then(Value::as_i64))
            .ok_or(ArrError::Parse)?;
        if self.do_refreshing(artist).await? {
            return Ok(false);
        }
        let mut off = self.albums_of(artist, false).await?;
        off.retain(|i| a.albums.contains(i));
        let mut o = Opening {
            artist,
            album: a.album,
            ..Opening::default()
        };
        if a.artist.is_none() && !off.is_empty() {
            // Sent long ago, and off by now: somebody wanted it like that.
            opens(&o);
            return Ok(true);
        }
        if a.artist.is_none() && !self.came_since(artist, a.since).await? {
            opens(&o);
            return Ok(true);
        }
        o.artist_on = self.artist_if_off(artist, &a.asked).await?;
        // Nobody but the owner switches off what was on before us.
        let by_hand = |now: &ArtistOn| match &a.was {
            Some(was) => was.by_hand(now),
            None => a.artist.is_some(),
        };
        if o.artist_on.as_ref().is_some_and(by_hand) {
            // The owner switched it off while we waited for somebody's refresh to end.
            return Ok(true);
        }
        if let Some(on) = &mut o.artist_on {
            on.before.retain(|i| !a.albums.contains(i));
            on.new_items = on.new_items.take().filter(|_| a.album != 0);
        }
        if off.is_empty() && o.artist_on.is_none() && a.artist.is_some() {
            return Ok(true);
        }
        self.open(&opens, &o, false).await?;
        self.watch(&off, true).await?;
        Ok(false)
    }

    /// Waits until Lidarr is through with an artist we just added: the refresh, and the folder scan
    /// after it, which applies what we ordered (at most about a minute). Work on other artists or on
    /// all of them is none of our business and may take hours.
    async fn wait_for_artist(&self, artist: i64) -> Result<(), ArrError> {
        for _ in 0..30 {
            let cmds = self.h.get("/command", &[]).await?;
            if !at_work(&cmds).contains(&vec![artist]) {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        Err(busy())
    }

    /// Lidarr turns down whatever it finds for an album whose songs it has not read yet, and the next search is hours away.
    /// Waits for them (at most about half a minute); without an answer the search begins all the same.
    async fn wait_for_songs(&self, album: i64) {
        let id = album.to_string();
        for round in 0..30 {
            let Ok(v) = self.h.get("/track", &[("albumId", &id)]).await else {
                return;
            };
            let there = v.as_array().is_none_or(|l| !l.is_empty());
            if there && round == 0 {
                return;
            }
            // The first songs are there a moment before the last ones.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if there {
                return;
            }
        }
    }

    /// `PUT /album/monitor`, checked by reading the album back.
    async fn watch_for_sure(&self, id: i64) -> Result<(), ArrError> {
        for round in 0..6 {
            self.watch(&[id], true).await?;
            let back = self.h.get(&format!("/album/{id}"), &[]).await?;
            if back.get("monitored").and_then(Value::as_bool) == Some(true) {
                return Ok(());
            }
            if round < 5 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
        Err(ArrError::Network(
            "Lidarr did not keep the album monitored.".into(),
        ))
    }

    /// The artist's albums that Lidarr watches, or does not.
    async fn albums_of(&self, artist: i64, watched: bool) -> Result<Vec<i64>, ArrError> {
        Ok(ids(&self.album_rows(artist, watched).await?))
    }

    async fn album_rows(&self, artist: i64, watched: bool) -> Result<Vec<Value>, ArrError> {
        let id = artist.to_string();
        let v = self.h.get("/album", &[("artistId", &id)]).await?;
        let Value::Array(mut rows) = v else {
            return Err(ArrError::Parse);
        };
        rows.retain(|a| a.get("monitored").and_then(Value::as_bool) == Some(watched));
        Ok(rows)
    }

    async fn watch(&self, albums: &[i64], on: bool) -> Result<(), ArrError> {
        if albums.is_empty() {
            return Ok(());
        }
        let body = json!({"albumIds": albums, "monitored": on});
        self.h
            .call(Method::Put, "/album/monitor", &[], Some(&body))
            .await
            .map(|_| ())
    }

    async fn do_stop_artist(&self, a: &ArtistStop) -> Result<bool, ArrError> {
        // After a reset of Lidarr the number may belong to somebody else.
        let same = match self.h.get(&format!("/artist/{}", a.id), &[]).await {
            Ok(v) => s(&v, "foreignArtistId").is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid)),
            Err(ArrError::NotFound) => false,
            Err(e) => return Err(e),
        };
        if !same {
            return Ok(true);
        }
        let ours = |album: i64| {
            !a.keep.contains(&album) && a.albums.as_ref().is_none_or(|l| l.contains(&album))
        };
        if a.albums.is_none() {
            // Nor does it bring what comes out later.
            self.h
                .call(
                    Method::Put,
                    "/artist/editor",
                    &[],
                    Some(&json!({
                        "artistIds": [a.id],
                        "monitored": !a.keep.is_empty(),
                        "monitorNewItems": "none"
                    })),
                )
                .await?;
        }
        let mut off = self.albums_of(a.id, true).await?;
        off.retain(|i| ours(*i));
        self.watch(&off, false).await?;
        if let Some(was) = &a.artist_off {
            self.rest_artist(a.id, was).await?;
        }
        let q = self
            .h
            .get(
                "/queue",
                &[
                    ("page", "1"),
                    ("pageSize", "1000"),
                    ("includeUnknownArtistItems", "true"),
                ],
            )
            .await?;
        let all = records(&q)?;
        let mut ended: Vec<String> = Vec::new();
        for r in all {
            let Some(d) = s(r, "downloadId").filter(|d| !d.is_empty() && !ended.contains(d)) else {
                continue;
            };
            // One download may bring several albums: all of them must be ours and on their way.
            let whole = all
                .iter()
                .filter(|x| s(x, "downloadId").as_ref() == Some(&d))
                .all(|x| {
                    x.get("artistId").and_then(Value::as_i64) == Some(a.id)
                        && x.get("albumId").and_then(Value::as_i64).is_some_and(ours)
                        && !s(x, "status").is_some_and(|t| t.eq_ignore_ascii_case("completed"))
                        && s(x, "trackedDownloadState")
                            .is_none_or(|t| t.eq_ignore_ascii_case("downloading"))
                });
            let Some(id) = r.get("id").and_then(Value::as_i64).filter(|_| whole) else {
                continue;
            };
            self.end_download(id, false).await?;
            ended.push(d);
        }
        let cmds = self.h.get("/command", &[]).await?;
        let busy = cmds.as_array().is_some_and(|l| {
            l.iter().any(|c| {
                // The folder scan after an add switches the ordered albums on once more.
                let works = |n: String| {
                    n == "RefreshArtist" || n == "RescanFolders" || n.ends_with("Search")
                };
                s(c, "name").is_some_and(works)
                    && s(c, "status").is_some_and(|t| t == "queued" || t == "started")
            })
        });
        Ok(off.is_empty() && ended.is_empty() && !busy)
    }

    async fn do_not_stuck(&self, album: i64, today: String) -> Result<bool, ArrError> {
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        let later = s(&v, "releaseDate").is_some_and(|d| d.get(..10) > Some(today.as_str()));
        Ok(stat(&v, "trackFileCount") > 0 || later)
    }

    /// Takes a download out of Lidarr and its download client. `never`: this release is not taken again.
    async fn end_download(&self, queue_id: i64, never: bool) -> Result<(), ArrError> {
        let gone = self
            .h
            .call(
                Method::Delete,
                &format!("/queue/{queue_id}"),
                &[
                    ("removeFromClient", "true"),
                    ("blocklist", if never { "true" } else { "false" }),
                    ("skipRedownload", "true"),
                ],
                None,
            )
            .await;
        match gone {
            Ok(_) | Err(ArrError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn do_search(&self, text: &str) -> Result<MusicSearchResult, ArrError> {
        let v = self.h.get("/search", &[("term", text)]).await?;
        let mut out = MusicSearchResult::default();
        for hit in v.as_array().ok_or(ArrError::Parse)? {
            if let Some(a) = hit.get("artist").and_then(artist_hit) {
                if !out.artists.iter().any(|x| x.mbid == a.mbid) {
                    out.artists.push(a);
                }
            } else if let Some(a) = hit.get("album").and_then(album_hit)
                && !out.albums.iter().any(|x| x.mbid == a.mbid)
            {
                out.albums.push(a);
            }
        }
        Ok(out)
    }

    async fn do_album_facts(&self, mbid: &str) -> Result<Option<MusicAlbumHit>, ArrError> {
        Self::check(mbid)?;
        let term = format!("lidarr:{mbid}");
        let v = self.h.get("/album/lookup", &[("term", &term)]).await?;
        Ok(v.as_array()
            .ok_or(ArrError::Parse)?
            .iter()
            .filter_map(album_hit)
            .find(|a| a.mbid.eq_ignore_ascii_case(mbid)))
    }

    async fn do_artist_kept(&self, mbid: String) -> Result<Option<MusicArtistDetail>, ArrError> {
        Self::check(&mbid)?;
        let v = self.h.get("/artist", &[("mbId", &mbid)]).await?;
        let row = v.as_array().ok_or(ArrError::Parse)?.iter().find_map(|a| {
            artist_hit(a)
                .filter(|h| h.mbid.eq_ignore_ascii_case(&mbid))
                .zip(a["id"].as_i64())
        });
        let Some((artist, id)) = row.filter(|(_, id)| *id > 0) else {
            return Ok(None);
        };
        let v = self
            .h
            .get("/album", &[("artistId", &id.to_string())])
            .await?;
        let mut albums: Vec<MusicAlbumHit> = Vec::new();
        for mut a in v
            .as_array()
            .ok_or(ArrError::Parse)?
            .iter()
            .filter_map(album_hit)
        {
            a.artist.get_or_insert_with(|| artist.name.clone());
            a.artist_mbid.get_or_insert_with(|| artist.mbid.clone());
            if !albums.iter().any(|x| x.mbid == a.mbid) {
                albums.push(a);
            }
        }
        albums.sort_by(|a, b| b.release_date.cmp(&a.release_date));
        Ok(Some(MusicArtistDetail { artist, albums }))
    }

    async fn do_artist_facts(&self, mbid: &str) -> Result<Option<MusicArtistDetail>, ArrError> {
        Self::check(mbid)?;
        let term = format!("lidarr:{mbid}");
        let v = self.h.get("/artist/lookup", &[("term", &term)]).await?;
        let Some(artist) = v
            .as_array()
            .ok_or(ArrError::Parse)?
            .iter()
            .filter_map(artist_hit)
            .find(|a| a.mbid.eq_ignore_ascii_case(mbid))
        else {
            return Ok(None);
        };
        let v = self
            .h
            .get("/album/lookup", &[("term", &artist.name)])
            .await?;
        let mut albums: Vec<MusicAlbumHit> = Vec::new();
        for a in v.as_array().into_iter().flatten().filter_map(album_hit) {
            if a.artist_mbid.as_deref() == Some(artist.mbid.as_str())
                && !albums.iter().any(|x| x.mbid == a.mbid)
            {
                albums.push(a);
            }
        }
        albums.sort_by(|a, b| b.release_date.cmp(&a.release_date));
        Ok(Some(MusicArtistDetail { artist, albums }))
    }

    async fn do_add_artist(&self, a: &AddArtist, opens: Opens) -> Result<ArtistSent, ArrError> {
        Self::check(&a.mbid)?;
        let term = format!("lidarr:{}", a.mbid);
        let found = self.h.get("/artist/lookup", &[("term", &term)]).await?;
        let known = found
            .as_array()
            .ok_or(ArrError::Parse)?
            .first()
            .cloned()
            .ok_or_else(|| ArrError::Invalid("Lidarr does not know this artist.".into()))?;
        if let Some(id) = known.get("id").and_then(Value::as_i64).filter(|i| *i > 0) {
            // By a call of ours whose answer got lost: all of it is ours, and Lidarr searches by itself.
            if a.begun {
                return Ok(ArtistSent { id, albums: None });
            }
            let mut on = Vec::new();
            if wants_albums(&a.monitor) {
                // An album request brings its artist in with every other album switched off.
                self.wait_for_artist(id).await?;
                on = self.albums_of(id, false).await?;
                let off = known.get("monitored").and_then(Value::as_bool) != Some(true);
                let artist_on = if off {
                    Some(ArtistOn {
                        before: self.albums_of(id, true).await?,
                        new_items: None,
                        brought: false,
                    })
                } else {
                    None
                };
                let o = Opening {
                    step: Step::On,
                    artist: id,
                    album: 0,
                    albums: on.clone(),
                    artist_on,
                };
                if (off || !on.is_empty()) && !opens(&o) {
                    return Err(ArrError::Network(
                        "The albums could not be written down.".into(),
                    ));
                }
                if off {
                    self.h
                        .call(
                            Method::Put,
                            "/artist/editor",
                            &[],
                            Some(&json!({"artistIds": [id], "monitored": true})),
                        )
                        .await?;
                }
                self.watch(&on, true).await?;
            }
            self.command(json!({"name": "ArtistSearch", "artistId": id}))
                .await?;
            return Ok(ArtistSent {
                id,
                albums: Some(on),
            });
        }
        let name = s(&known, "artistName").ok_or(ArrError::Parse)?;
        let body = json!({
            "foreignArtistId": a.mbid,
            "artistName": name,
            "qualityProfileId": a.quality_profile_id,
            "metadataProfileId": a.metadata_profile_id,
            "rootFolderPath": a.root_folder,
            "monitored": true,
            "monitorNewItems": a.monitor_new_items,
            "addOptions": {"monitor": a.monitor, "searchForMissingAlbums": true},
        });
        let made = self
            .bring_in("/artist", &body, &opens, true, a.begun)
            .await?;
        made.get("id")
            .and_then(Value::as_i64)
            .map(|id| ArtistSent { id, albums: None })
            .ok_or(ArrError::Parse)
    }
}

impl<T: HttpTransport + 'static> LidarrApi for LidarrClient<T> {
    fn status(&self) -> Fut<'_, ArrStatus> {
        Box::pin(async move {
            let st = parse_status(&self.h.get("/system/status", &[]).await?)?;
            // Radarr and Sonarr answer the same route: only Lidarr counts here.
            if st.app.eq_ignore_ascii_case("lidarr") {
                Ok(st)
            } else {
                Err(ArrError::NotFound)
            }
        })
    }
    fn quality_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/qualityprofile", &[]).await?, "name") })
    }
    fn metadata_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/metadataprofile", &[]).await?, "name") })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        Box::pin(async move { parse_root_folders(&self.h.get("/rootfolder", &[]).await?) })
    }
    fn add_album(&self, a: &AddAlbum) -> Fut<'_, AlbumSent> {
        let a = a.clone();
        Box::pin(async move { self.do_add_album(&a, std::sync::Arc::new(|_| true)).await })
    }
    fn add_album_told(&self, a: &AddAlbum, opens: Opens) -> Fut<'_, AlbumSent> {
        let a = a.clone();
        Box::pin(async move { self.do_add_album(&a, opens).await })
    }
    fn settle(&self, a: &Settle, opens: Opens) -> Fut<'_, bool> {
        let a = a.clone();
        Box::pin(async move { self.do_settle(&a, opens).await })
    }
    fn refreshing(&self, artist: i64) -> Fut<'_, bool> {
        Box::pin(self.do_refreshing(artist))
    }
    fn own_grabs(&self, album: i64, search: i64) -> Fut<'_, Option<Vec<String>>> {
        Box::pin(self.do_own_grabs(album, search))
    }
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool> {
        let a = a.clone();
        Box::pin(async move { self.do_stop_album(&a).await })
    }
    fn add_artist(&self, a: &AddArtist, opens: Opens) -> Fut<'_, ArtistSent> {
        let a = a.clone();
        Box::pin(async move { self.do_add_artist(&a, opens).await })
    }
    fn stop_artist(&self, a: &ArtistStop) -> Fut<'_, bool> {
        let a = a.clone();
        Box::pin(async move { self.do_stop_artist(&a).await })
    }
    fn album_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>> {
        let mbid = mbid.to_owned();
        Box::pin(async move {
            Self::check(&mbid)?;
            let v = self.h.get("/album", &[("foreignAlbumId", &mbid)]).await?;
            Ok(v.as_array().and_then(|l| l.first()).and_then(progress_of))
        })
    }
    fn artist_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>> {
        let mbid = mbid.to_owned();
        Box::pin(async move {
            Self::check(&mbid)?;
            let v = self.h.get("/artist", &[("mbId", &mbid)]).await?;
            Ok(v.as_array().and_then(|l| l.first()).and_then(progress_of))
        })
    }
    fn numbers(&self, mbid: &str, whole: bool) -> Fut<'_, Option<(i64, i64)>> {
        Box::pin(self.do_numbers(mbid.to_owned(), whole))
    }
    fn artist_wide(&self, mbid: &str) -> Fut<'_, Option<Vec<u8>>> {
        Box::pin(self.do_artist_wide(mbid.to_owned()))
    }
    fn queued(&self) -> Fut<'_, Vec<Queued>> {
        Box::pin(self.do_queued())
    }
    fn song_wanted(&self, album: i64) -> Fut<'_, Option<SongWanted>> {
        Box::pin(self.do_song_wanted(album))
    }
    fn song_there(&self, album: i64) -> Fut<'_, Option<String>> {
        Box::pin(self.do_song_there(album))
    }
    fn song_files(&self, download: &str) -> Fut<'_, Vec<SongFile>> {
        Box::pin(self.do_song_files(download.to_owned()))
    }
    fn songs_held(&self, artist: i64) -> Fut<'_, Vec<SongFile>> {
        Box::pin(self.do_songs_held(artist))
    }
    fn song_at(&self, release: i64, track: i64) -> Fut<'_, Option<(String, String)>> {
        Box::pin(self.do_song_at(release, track))
    }
    fn take_song(&self, t: &TakeSong) -> Fut<'_, bool> {
        Box::pin(self.do_take_song(t.clone()))
    }
    fn turn_down(&self, row: i64, never: bool) -> Fut<'_, ()> {
        Box::pin(self.end_download(row, never))
    }
    fn album_now(&self, album: i64) -> Fut<'_, AlbumNow> {
        Box::pin(self.do_album_now(album))
    }
    fn pin_song(&self, album: i64, p: &SongPin) -> Fut<'_, Option<Pinned>> {
        Box::pin(self.do_pin_song(album, p.clone()))
    }
    fn any_release(&self, mbid: &str, release: i64) -> Fut<'_, ()> {
        Box::pin(self.do_any_release(mbid.to_owned(), release))
    }
    fn file_downloads(&self, album: i64) -> Fut<'_, Vec<(i64, String)>> {
        Box::pin(self.do_file_downloads(album))
    }
    fn watch_grabs(&self, album: i64, after: i64) -> Fut<'_, Vec<String>> {
        Box::pin(self.do_watch_grabs(album, after))
    }
    fn last_event(&self, album: i64) -> Fut<'_, Option<i64>> {
        Box::pin(self.do_last_event(album))
    }
    fn songs_past(&self, album: i64) -> Fut<'_, Vec<SongPast>> {
        Box::pin(self.do_songs_past(album))
    }
    fn disks(&self) -> Fut<'_, Vec<DiskRow>> {
        Box::pin(self.h.disks())
    }
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        Box::pin(self.do_homes())
    }
    fn lying(&self, folder: &str) -> Fut<'_, Option<Vec<Lying>>> {
        let folder = folder.to_owned();
        Box::pin(async move { self.h.lying(&folder).await })
    }
    fn unwatch(&self, album: i64) -> Fut<'_, bool> {
        Box::pin(self.do_unwatch(album))
    }
    fn drop_file(&self, album: i64, file: i64, path: &str) -> Fut<'_, bool> {
        let path = path.to_owned();
        Box::pin(async move { self.do_drop_file(album, file, &path).await })
    }
    fn drops_files(&self) -> bool {
        true
    }
    fn artist_tags(&self, artist: i64) -> Fut<'_, Option<Vec<i64>>> {
        Box::pin(async move {
            let v = match self.h.get(&format!("/artist/{artist}"), &[]).await {
                Err(ArrError::NotFound) => return Ok(None),
                v => v?,
            };
            let l = v.get("tags").and_then(Value::as_array);
            let l = l.ok_or(ArrError::Parse)?.iter();
            Ok(Some(l.filter_map(Value::as_i64).collect()))
        })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/tag", &[]).await?, "label") })
    }
    fn make_tag<'a>(&'a self, label: &'a str) -> Fut<'a, i64> {
        Box::pin(self.h.ensure_tag(label))
    }
    fn tag_artist(&self, artist: i64, tag: i64, on: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.h.set_tag(&ARTISTS, artist, tag, on).await })
    }
    fn not_stuck(&self, album: i64, today: &str) -> Fut<'_, bool> {
        Box::pin(self.do_not_stuck(album, today.to_owned()))
    }
    fn search_album(&self, album: i64, mbid: &str) -> Fut<'_, Option<i64>> {
        let mbid = mbid.to_owned();
        Box::pin(async move {
            let v = self.h.get(&format!("/album/{album}"), &[]).await?;
            if !s(&v, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&mbid)) {
                return Err(ArrError::NotFound);
            }
            self.command(json!({"name": "AlbumSearch", "albumIds": [album]}))
                .await
        })
    }
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            let id = album.to_string();
            let v = self.h.get("/trackfile", &[("albumId", &id)]).await?;
            let all = v.as_array().ok_or(ArrError::Parse)?;
            Ok(all.iter().filter_map(|f| s(f, "path")).collect())
        })
    }
    fn search(&self, text: &str) -> Fut<'_, MusicSearchResult> {
        let text = text.to_owned();
        Box::pin(async move { self.do_search(&text).await })
    }
    fn album_facts(&self, mbid: &str) -> Fut<'_, Option<MusicAlbumHit>> {
        let mbid = mbid.to_owned();
        Box::pin(async move { self.do_album_facts(&mbid).await })
    }
    fn artist_kept(&self, mbid: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        Box::pin(self.do_artist_kept(mbid.to_owned()))
    }

    fn artist_facts(&self, mbid: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        let mbid = mbid.to_owned();
        Box::pin(async move { self.do_artist_facts(&mbid).await })
    }
}
