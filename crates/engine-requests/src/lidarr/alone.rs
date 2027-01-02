//! One song out of an edition that has more on it: Lidarr only loads whole editions. The smallest edition with the song is
//! the only one it may take, and what came beside the song is told apart file by file.

use std::time::Duration;

use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method};

use super::{LidarrClient, ids, records};
use crate::arr::{ArrError, Home, s};
use crate::song::is_title_song;

/// So many editions of an album are looked through for the song.
const EDITIONS: usize = 40;
/// Two recordings of one song differ by this much at most.
const SAME_MS: u64 = 3_000;
/// So much of the history of an album is read (`history` asks for it in words).
const MOST_EVENTS: usize = 1000;

/// A song on an edition of Lidarr's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongOn {
    /// Lidarr's number of the song there.
    pub track: i64,
    /// MusicBrainz recording.
    pub recording: String,
    pub title: String,
    pub length_ms: u64,
    /// The number of its file; 0: it has none.
    pub file: i64,
}

/// A file Lidarr keeps for an album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumFile {
    pub id: i64,
    /// As Lidarr sees it.
    pub path: String,
    pub size: u64,
    /// What is in it, on the edition Lidarr goes by.
    pub songs: Vec<SongOn>,
}

/// A file a song of an album had at some time, whether it is still there or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongPast {
    /// Lidarr may not know any more which song it was: then both are empty.
    pub recording: String,
    pub title: String,
    /// The download that brought it, if Lidarr knows one.
    pub from: Option<String>,
}

/// An album as it stands in Lidarr now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumNow {
    /// The MusicBrainz release group.
    pub mbid: String,
    pub artist: i64,
    pub artist_mbid: String,
    pub artist_name: String,
    /// The folder of the artist, as Lidarr sees it.
    pub artist_dir: String,
    pub watched: bool,
    /// Lidarr may take any edition.
    pub any: bool,
    /// The edition it goes by: its number and MusicBrainz id.
    pub release: i64,
    pub release_mbid: String,
    pub songs: Vec<SongOn>,
    pub files: Vec<AlbumFile>,
}

/// The song an edition is looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongPin {
    /// The album must still carry this MusicBrainz id.
    pub mbid: String,
    /// The edition MusicBrainz says is the smallest.
    pub release: String,
    pub recording: String,
    pub title: String,
    pub length_ms: u64,
}

/// The one edition Lidarr may take now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinned {
    pub release: i64,
    pub release_mbid: String,
    /// Lidarr's number of the song on it.
    pub track: i64,
    /// So many songs are on it.
    pub songs: u32,
}

fn number(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

fn is_on(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool) == Some(true)
}

fn song_on(t: &Value) -> SongOn {
    SongOn {
        track: number(t, "id"),
        recording: s(t, "foreignRecordingId")
            .unwrap_or_default()
            .to_ascii_lowercase(),
        title: s(t, "title").unwrap_or_default(),
        length_ms: u64::try_from(number(t, "duration")).unwrap_or(0),
        file: number(t, "trackFileId"),
    }
}

/// The song on an edition: by its recording, and with `by_name` by title and length, as another release of it may carry
/// another recording id.
pub fn find_song<'a>(
    songs: &'a [SongOn],
    recording: &str,
    title: &str,
    length_ms: u64,
    by_name: bool,
) -> Option<&'a SongOn> {
    songs
        .iter()
        .find(|t| t.recording.eq_ignore_ascii_case(recording))
        .or_else(|| {
            let near = |t: &&SongOn| {
                t.length_ms > 0 && length_ms > 0 && t.length_ms.abs_diff(length_ms) <= SAME_MS
            };
            // Never by the count: an edition of one song could be a remix.
            let named = |t: &&SongOn| is_title_song(&t.title, title, 0);
            let mut l = songs.iter().filter(|_| by_name).filter(near).filter(named);
            l.next().filter(|_| l.next().is_none())
        })
}

impl<T: HttpTransport> LidarrClient<T> {
    async fn tracks(&self, key: &str, id: i64) -> Result<Vec<SongOn>, ArrError> {
        let v = self.h.get("/track", &[(key, &id.to_string())]).await?;
        let l = v.as_array().ok_or(ArrError::Parse)?;
        Ok(l.iter().map(song_on).collect())
    }

    pub(super) async fn do_album_now(&self, album: i64) -> Result<AlbumNow, ArrError> {
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        let artist = v.get("artist").unwrap_or(&Value::Null);
        let text = |v: &Value, k: &str| s(v, k).unwrap_or_default();
        let on = v
            .get("releases")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|r| is_on(r, "monitored"));
        let release = on.map_or(0, |r| number(r, "id"));
        let songs = if release > 0 {
            self.tracks("albumReleaseId", release).await?
        } else {
            Vec::new()
        };
        let id = album.to_string();
        let files = self.h.get("/trackfile", &[("albumId", &id)]).await?;
        let files = files.as_array().ok_or(ArrError::Parse)?;
        Ok(AlbumNow {
            mbid: text(&v, "foreignAlbumId").to_ascii_lowercase(),
            artist: number(&v, "artistId"),
            artist_mbid: text(artist, "foreignArtistId").to_ascii_lowercase(),
            artist_name: text(artist, "artistName"),
            artist_dir: text(artist, "path"),
            watched: is_on(&v, "monitored"),
            any: v.get("anyReleaseOk").and_then(Value::as_bool) != Some(false),
            release,
            release_mbid: on.map(|r| text(r, "foreignReleaseId")).unwrap_or_default(),
            files: files
                .iter()
                .filter(|f| number(f, "id") > 0 && number(f, "albumId") == album)
                .map(|f| AlbumFile {
                    id: number(f, "id"),
                    path: text(f, "path"),
                    size: f.get("size").and_then(Value::as_u64).unwrap_or(0),
                    songs: songs
                        .iter()
                        .filter(|t| t.file == number(f, "id"))
                        .cloned()
                        .collect(),
                })
                .collect(),
            songs,
        })
    }

    /// Lets Lidarr take `release` alone, or (`any`) whatever edition comes, and reads it back.
    async fn hold_release(&self, album: i64, release: i64, any: bool) -> Result<(), ArrError> {
        for round in 0..6 {
            if round > 0 {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            let path = format!("/album/{album}");
            let mut v = self.h.get(&path, &[]).await?;
            let rows = v.get_mut("releases").and_then(Value::as_array_mut);
            let rows = rows.ok_or(ArrError::Parse)?;
            let right = rows
                .iter()
                .all(|r| is_on(r, "monitored") == (number(r, "id") == release));
            let here = rows.iter().any(|r| number(r, "id") == release);
            if !here {
                return Err(ArrError::NotFound);
            }
            // Lidarr expects exactly one of them to be on.
            for r in rows {
                r["monitored"] = json!(number(r, "id") == release);
            }
            if right && is_on(&v, "anyReleaseOk") == any {
                return Ok(());
            }
            v["anyReleaseOk"] = json!(any);
            self.h.call(Method::Put, &path, &[], Some(&v)).await?;
        }
        Err(ArrError::Network("Lidarr did not keep the edition.".into()))
    }

    /// `None`: no edition of this album has the song.
    pub(super) async fn do_pin_song(
        &self,
        album: i64,
        p: SongPin,
    ) -> Result<Option<Pinned>, ArrError> {
        self.wait_for_songs(album).await;
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        if !s(&v, "foreignAlbumId").is_some_and(|f| f.eq_ignore_ascii_case(&p.mbid)) {
            return Err(ArrError::NotFound);
        }
        let rows = v.get("releases").and_then(Value::as_array);
        let mut rows: Vec<&Value> = rows.into_iter().flatten().collect();
        let official =
            |r: &Value| s(r, "status").is_none_or(|t| t.eq_ignore_ascii_case("official"));
        let wanted = |r: &Value| {
            s(r, "foreignReleaseId").is_some_and(|f| f.eq_ignore_ascii_case(&p.release))
        };
        rows.retain(|r| official(r));
        rows.sort_by_key(|r| (!wanted(r), number(r, "trackCount")));
        let mut named: Option<Pinned> = None;
        let mut found: Option<Pinned> = None;
        for r in rows.into_iter().take(EDITIONS) {
            let release = number(r, "id");
            let songs = self.tracks("albumReleaseId", release).await?;
            let seat = |t: &SongOn| Pinned {
                release,
                release_mbid: s(r, "foreignReleaseId").unwrap_or_default(),
                track: t.track,
                songs: u32::try_from(songs.len()).unwrap_or(u32::MAX),
            };
            if let Some(t) = find_song(&songs, &p.recording, &p.title, p.length_ms, false) {
                found = Some(seat(t));
                break;
            }
            if named.is_none() {
                named = find_song(&songs, &p.recording, &p.title, p.length_ms, true).map(seat);
            }
        }
        let Some(one) = found.or(named) else {
            return Ok(None);
        };
        self.hold_release(album, one.release, false).await?;
        Ok(Some(one))
    }

    pub(super) async fn do_any_release(&self, mbid: String, release: i64) -> Result<(), ArrError> {
        let Some((album, _)) = self.do_numbers(mbid, false).await? else {
            return Ok(());
        };
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        if v.get("anyReleaseOk").and_then(Value::as_bool) != Some(false) {
            return Ok(()); // somebody decided already
        }
        let rows = v.get("releases").and_then(Value::as_array);
        let rows: Vec<Value> = rows.into_iter().flatten().cloned().collect();
        let now = rows.iter().find(|r| is_on(r, "monitored"));
        let back = if ids(&rows).contains(&release) {
            release
        } else {
            now.map_or(0, |r| number(r, "id"))
        };
        self.hold_release(album, back, true).await
    }

    /// Which download brought each file of an album, by Lidarr's own history. What is not in it nobody can prove.
    pub(super) async fn do_file_downloads(
        &self,
        album: i64,
    ) -> Result<Vec<(i64, String)>, ArrError> {
        let rows = self.history(album, Some("3")).await?;
        Ok(rows
            .iter()
            .filter(|r| {
                s(r, "eventType").is_some_and(|t| t.eq_ignore_ascii_case("trackFileImported"))
            })
            .filter_map(|r| {
                let file = said(r, "fileId")?.parse().ok()?;
                Some((file, s(r, "downloadId").filter(|d| !d.is_empty())?))
            })
            .collect())
    }

    /// Every file a song of the album ever had, as far as Lidarr wrote it down: imported, replaced or deleted.
    pub(super) async fn do_songs_past(&self, album: i64) -> Result<Vec<SongPast>, ArrError> {
        let mut out = Vec::new();
        for kind in ["3", "5"] {
            let rows = self.history(album, Some(kind)).await?;
            if rows.len() >= MOST_EVENTS {
                // What was before nobody tells.
                out.push(SongPast {
                    recording: String::new(),
                    title: String::new(),
                    from: None,
                });
            }
            for r in rows {
                let is = |t: &str| s(&r, "eventType").is_some_and(|e| e.eq_ignore_ascii_case(t));
                if !is("trackFileImported") && !is("trackFileDeleted") {
                    continue;
                }
                let song = r.get("track").map(song_on).unwrap_or_default();
                out.push(SongPast {
                    recording: song.recording,
                    title: song.title,
                    from: s(&r, "downloadId").filter(|d| !d.is_empty() && is("trackFileImported")),
                });
            }
        }
        Ok(out)
    }

    /// The last thing Lidarr wrote down about the album; it counts them up. 0: nothing yet.
    pub(super) async fn do_last_event(&self, album: i64) -> Result<Option<i64>, ArrError> {
        let rows = self.history(album, None).await?;
        Ok(Some(
            rows.iter().map(|r| number(r, "id")).max().unwrap_or(0),
        ))
    }

    /// The artists Lidarr has files of, and where.
    pub(super) async fn do_homes(&self) -> Result<Vec<Home>, ArrError> {
        let v = self.h.get("/artist", &[]).await?;
        let l = v.as_array().ok_or(ArrError::Parse)?;
        let files = |a: &Value| {
            number(
                a.get("statistics").unwrap_or(&Value::Null),
                "trackFileCount",
            )
        };
        Ok(l.iter()
            .filter(|a| files(a) > 0)
            .map(|a| Home {
                number: Some(number(a, "id")),
                folder: s(a, "path"),
            })
            .collect())
    }

    /// What Lidarr took by itself after the event with this number, because it watches the album: after a download that failed, or from a feed.
    pub(super) async fn do_watch_grabs(
        &self,
        album: i64,
        after: i64,
    ) -> Result<Vec<String>, ArrError> {
        let rows = self.history(album, Some("1")).await?;
        Ok(rows
            .iter()
            .filter(|r| {
                s(r, "eventType").is_some_and(|t| t.eq_ignore_ascii_case("grabbed"))
                    && said(r, "releaseSource").is_some_and(|t| t == "Search" || t == "Rss")
                    && number(r, "id") > after
            })
            .filter_map(|r| s(r, "downloadId").filter(|d| !d.is_empty()))
            .collect())
    }

    async fn history(&self, album: i64, kind: Option<&str>) -> Result<Vec<Value>, ArrError> {
        let id = album.to_string();
        let mut query = vec![
            ("page", "1"),
            ("pageSize", "1000"),
            ("sortKey", "date"),
            ("sortDirection", "descending"),
            ("albumId", id.as_str()),
            ("includeTrack", "true"),
        ];
        query.extend(kind.map(|k| ("eventType", k)));
        let v = self.h.get("/history", &query).await?;
        let mut rows = records(&v)?.clone();
        rows.retain(|r| number(r, "albumId") == album);
        Ok(rows)
    }

    /// Stops watching an album, read back: a refresh that runs may write what was there before.
    /// The one place that tells Lidarr to delete a file: by its number, and only while that number is this path of this album.
    pub(super) async fn do_drop_file(
        &self,
        album: i64,
        file: i64,
        path: &str,
    ) -> Result<bool, ArrError> {
        if album <= 0 || file <= 0 || path.is_empty() {
            return Ok(false);
        }
        let at = format!("/trackfile/{file}");
        let v = match self.h.get(&at, &[]).await {
            Err(ArrError::NotFound) => return Ok(false),
            v => v?,
        };
        let same = number(&v, "id") == file
            && number(&v, "albumId") == album
            && s(&v, "path").as_deref() == Some(path);
        if !same {
            return Ok(false);
        }
        match self.h.call(Method::Delete, &at, &[], None).await {
            Ok(_) | Err(ArrError::NotFound) => Ok(true),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn do_unwatch(&self, album: i64) -> Result<bool, ArrError> {
        self.watch(&[album], false).await?;
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        Ok(!is_on(&v, "monitored"))
    }
}

/// A field of a history row's `data`; Lidarr writes their names in either case.
fn said(row: &Value, k: &str) -> Option<String> {
    let data = row.get("data")?.as_object()?;
    let hit = data.iter().find(|(n, _)| n.eq_ignore_ascii_case(k))?.1;
    hit.as_str()
        .map(str::to_owned)
        .or_else(|| hit.as_i64().map(|n| n.to_string()))
}
