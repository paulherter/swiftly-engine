//! Lidarr v1 client for music requests. Same transport rules as Radarr and Sonarr (one origin,
//! no redirects, capped answers); the album and artist are found by their MusicBrainz id, which
//! Lidarr calls `foreignAlbumId` (a release group) and `foreignArtistId`.

use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method, Url};

use crate::arr::{
    ArrError, ArrHttp, ArrStatus, Fut, Named, RootFolder, parse_named, parse_root_folders,
    parse_status, s,
};
use crate::net::{ArrTransport, parse_base_url};

/// Values Lidarr accepts for `addOptions.monitor` of an artist.
pub const MONITOR_OPTIONS: [&str; 7] = [
    "all", "future", "missing", "existing", "latest", "first", "none",
];
/// Values Lidarr accepts for `monitorNewItems`.
pub const MONITOR_NEW_OPTIONS: [&str; 3] = ["all", "new", "none"];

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
    pub monitor_new_items: String,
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

/// A request's part in Lidarr that nobody wants any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumStop {
    /// Lidarr's id of the album, and the MusicBrainz id it must still carry.
    pub id: i64,
    pub mbid: String,
    /// The download ids our own search brought.
    pub downloads: Vec<String>,
    /// Stop watching the album, because we switched it on.
    pub unwatch: bool,
}

/// What the music requests need from Lidarr.
pub trait LidarrApi: Send + Sync {
    fn status(&self) -> Fut<'_, ArrStatus>;
    fn quality_profiles(&self) -> Fut<'_, Vec<Named>>;
    fn metadata_profiles(&self) -> Fut<'_, Vec<Named>>;
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>>;
    /// Adds the album (and its artist, unmonitored apart from it) and starts the search.
    /// Returns the Lidarr album id; an album Lidarr has already is monitored and searched again.
    fn add_album(&self, a: &AddAlbum) -> Fut<'_, AlbumSent>;
    /// The download ids our own search (a command id) grabbed for the album; `None` while it
    /// still runs. A search Lidarr no longer knows brought nothing that could be proven ours.
    fn own_grabs(&self, album: i64, search: i64) -> Fut<'_, Option<Vec<String>>>;
    /// Ends our own downloads that still run. Finished ones, downloads that also bring another
    /// album, and an id that belongs to another album by now are left alone. `false`: Lidarr
    /// does not list a download (yet: it looks at its download client once a minute).
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool>;
    /// Adds the artist and starts the search. Returns the Lidarr artist id.
    fn add_artist(&self, a: &AddArtist) -> Fut<'_, i64>;
    /// `None`: Lidarr does not have it.
    fn album_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>>;
    fn artist_progress(&self, mbid: &str) -> Fut<'_, Option<LidarrProgress>>;
    /// The paths of an album's files, as Lidarr sees them.
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>>;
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

/// The sentence an admin sees for a failed Lidarr call.
pub fn user_text(e: &ArrError) -> String {
    match e {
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
            Ok(v) => s(&v, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid)),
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
            let gone = self
                .h
                .call(
                    Method::Delete,
                    &format!("/queue/{id}"),
                    &[
                        ("removeFromClient", "true"),
                        ("blocklist", "false"),
                        ("skipRedownload", "true"),
                    ],
                    None,
                )
                .await;
            match gone {
                Ok(_) | Err(ArrError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(listed)
    }

    async fn do_add_album(&self, a: &AddAlbum) -> Result<AlbumSent, ArrError> {
        Self::check(&a.mbid)?;
        let term = format!("lidarr:{}", a.mbid);
        let found = self.h.get("/album/lookup", &[("term", &term)]).await?;
        let mut album = found
            .as_array()
            .and_then(|l| {
                l.iter()
                    .find(|x| {
                        s(x, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&a.mbid))
                    })
                    .or_else(|| l.first())
            })
            .cloned()
            .ok_or_else(|| ArrError::Invalid("Lidarr does not know this album.".into()))?;
        let have = album.get("id").and_then(Value::as_i64).filter(|i| *i > 0);
        let watched = album.get("monitored").and_then(Value::as_bool) == Some(true);
        let switched_on = have.is_none() || !watched;
        let id = if let Some(id) = have {
            id
        } else {
            // The way Lidarr's own UI adds an album: the artist comes in with `monitor: none`
            // (no other album of it is wanted) and no search of its own.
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
            artist["monitorNewItems"] = json!(a.monitor_new_items);
            artist["addOptions"] = json!({"monitor": "none", "searchForMissingAlbums": false});
            let made = self
                .h
                .call(Method::Post, "/album", &[], Some(&album))
                .await?;
            made.get("id")
                .and_then(Value::as_i64)
                .ok_or(ArrError::Parse)?
        };
        // Lidarr refreshes a new artist in the background and that refresh applies
        // `monitor: none` to every album, ours included: monitor only after it is done.
        let search = self.monitor_and_search(id).await?;
        Ok(AlbumSent {
            id,
            search,
            switched_on,
        })
    }

    /// Waits until Lidarr has no artist refresh running or queued (at most about a minute).
    async fn wait_for_refresh(&self) -> Result<(), ArrError> {
        for _ in 0..30 {
            let cmds = self.h.get("/command", &[]).await?;
            let busy = cmds.as_array().is_some_and(|l| {
                l.iter().any(|c| {
                    s(c, "name").is_some_and(|n| n == "RefreshArtist")
                        && s(c, "status").is_some_and(|t| t == "queued" || t == "started")
                })
            });
            if !busy {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        Err(ArrError::Network(
            "Lidarr is still refreshing the artist.".into(),
        ))
    }

    /// `PUT /album/monitor`, checked by reading the album back, then the `AlbumSearch` command.
    async fn monitor_and_search(&self, id: i64) -> Result<Option<i64>, ArrError> {
        for round in 0..6 {
            self.wait_for_refresh().await?;
            self.h
                .call(
                    Method::Put,
                    "/album/monitor",
                    &[],
                    Some(&json!({"albumIds": [id], "monitored": true})),
                )
                .await?;
            let back = self.h.get(&format!("/album/{id}"), &[]).await?;
            if back.get("monitored").and_then(Value::as_bool) == Some(true) {
                return self
                    .command(json!({"name": "AlbumSearch", "albumIds": [id]}))
                    .await;
            }
            if round < 5 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
        Err(ArrError::Network(
            "Lidarr did not keep the album monitored.".into(),
        ))
    }

    async fn do_add_artist(&self, a: &AddArtist) -> Result<i64, ArrError> {
        Self::check(&a.mbid)?;
        let term = format!("lidarr:{}", a.mbid);
        let found = self.h.get("/artist/lookup", &[("term", &term)]).await?;
        let known = found
            .as_array()
            .and_then(|l| l.first())
            .cloned()
            .ok_or_else(|| ArrError::Invalid("Lidarr does not know this artist.".into()))?;
        if let Some(id) = known.get("id").and_then(Value::as_i64).filter(|i| *i > 0) {
            self.command(json!({"name": "ArtistSearch", "artistId": id}))
                .await?;
            return Ok(id);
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
            .h
            .call(Method::Post, "/artist", &[], Some(&body))
            .await?;
        made.get("id")
            .and_then(Value::as_i64)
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
        Box::pin(async move { self.do_add_album(&a).await })
    }
    fn own_grabs(&self, album: i64, search: i64) -> Fut<'_, Option<Vec<String>>> {
        Box::pin(self.do_own_grabs(album, search))
    }
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool> {
        let a = a.clone();
        Box::pin(async move { self.do_stop_album(&a).await })
    }
    fn add_artist(&self, a: &AddArtist) -> Fut<'_, i64> {
        let a = a.clone();
        Box::pin(async move { self.do_add_artist(&a).await })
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
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            let id = album.to_string();
            let v = self.h.get("/trackfile", &[("albumId", &id)]).await?;
            let all = v.as_array().ok_or(ArrError::Parse)?;
            Ok(all.iter().filter_map(|f| s(f, "path")).collect())
        })
    }
}
