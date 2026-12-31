//! What a request for one song needs from Lidarr beside the rest: which song a single is, the files of a download Lidarr did
//! not take, and taking one of them for that song. The way Lidarr's own page "manual import" goes.

use serde_json::{Value, json};
use swiftly_net::HttpTransport;

use super::{LidarrClient, Queued, records};
use crate::arr::{ArrError, s};
use crate::song::{SongFile, SongSlot, SongWanted, is_title_song};

/// So many editions of a single are looked at.
const EDITIONS: usize = 12;
/// Lidarr's reasons that have nothing to do with which song a file is.
const HELD_UP: [&str; 5] = ["unpack", "locked", "free space", "sample", "permission"];

/// Takes a file of a finished download for a song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeSong {
    pub artist: i64,
    pub album: i64,
    pub release: i64,
    pub track: i64,
    pub download: String,
    pub path: String,
    pub quality: Value,
    pub flags: i64,
}

fn number(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

fn has_file(track: &Value) -> bool {
    track.get("hasFile").and_then(Value::as_bool) == Some(true) || number(track, "trackFileId") > 0
}

/// A length as .NET writes it: `00:02:58.6260000`, with days as `1.00:02:58`.
fn span_ms(t: &str) -> u64 {
    let mut out = 0.0;
    for part in t.rsplit(':').zip([1.0, 60.0, 3600.0]) {
        let Ok(n) = part.0.parse::<f64>() else {
            return 0;
        };
        out += n * part.1;
    }
    if out.is_finite() && out > 0.0 {
        (out * 1000.0) as u64
    } else {
        0
    }
}

/// Downloaded, and Lidarr waits for somebody: its words. `None`: it goes on by itself.
fn stuck(r: &Value) -> Option<String> {
    let is =
        |k: &str, v: &[&str]| s(r, k).is_some_and(|t| v.iter().any(|x| t.eq_ignore_ascii_case(x)));
    let waits = is("trackedDownloadState", &["importFailed", "importBlocked"])
        || (is("trackedDownloadState", &["importPending"])
            && is("trackedDownloadStatus", &["warning", "error"]));
    waits.then(|| {
        let mut l: Vec<String> = Vec::new();
        for m in r
            .get("statusMessages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for t in m
                .get("messages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(t) = t.as_str().map(str::trim).filter(|t| !t.is_empty())
                    && !l.iter().any(|x| x == t)
                {
                    l.push(t.to_owned());
                }
            }
        }
        l.truncate(3);
        l.join(" ")
    })
}

impl<T: HttpTransport> LidarrClient<T> {
    pub(super) async fn do_queued(&self) -> Result<Vec<Queued>, ArrError> {
        let q = self
            .h
            .get("/queue", &[("page", "1"), ("pageSize", "1000")])
            .await?;
        Ok(records(&q)?
            .iter()
            .map(|r| Queued {
                artist: number(r, "artistId"),
                album: number(r, "albumId"),
                row: number(r, "id"),
                download: s(r, "downloadId").unwrap_or_default(),
                name: s(r, "title").unwrap_or_default(),
                stuck: stuck(r),
            })
            .collect())
    }

    pub(super) async fn do_song_wanted(&self, album: i64) -> Result<Option<SongWanted>, ArrError> {
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        if !s(&v, "albumType").is_some_and(|t| t.eq_ignore_ascii_case("single")) {
            return Ok(None);
        }
        let title = s(&v, "title").ok_or(ArrError::Parse)?;
        let artist_name = v
            .get("artist")
            .and_then(|a| s(a, "artistName"))
            .ok_or(ArrError::Parse)?;
        let mut editions: Vec<&Value> = v
            .get("releases")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect();
        let chosen = |r: &Value| r.get("monitored").and_then(Value::as_bool) == Some(true);
        editions.sort_by_key(|r| (!chosen(r), number(r, "trackCount")));
        let mut slots = Vec::new();
        for r in editions.into_iter().take(EDITIONS) {
            let release = number(r, "id");
            let id = release.to_string();
            let v = self.h.get("/track", &[("albumReleaseId", &id)]).await?;
            let tracks = v.as_array().ok_or(ArrError::Parse)?;
            let songs = u32::try_from(tracks.len()).unwrap_or(u32::MAX);
            let begun = tracks.iter().any(has_file);
            for t in tracks {
                let name = s(t, "title").unwrap_or_default();
                if is_title_song(&name, &title, songs) {
                    slots.push(SongSlot {
                        release,
                        track: number(t, "id"),
                        title: name,
                        length_ms: u64::try_from(number(t, "duration")).unwrap_or(0),
                        recording: s(t, "foreignRecordingId").filter(|r| !r.is_empty()),
                        songs,
                        chosen: chosen(r),
                        there: has_file(t),
                        begun,
                    });
                }
            }
        }
        Ok(Some(SongWanted {
            artist: number(&v, "artistId"),
            album,
            title,
            artist_name,
            slots,
        }))
    }

    /// The recording of the one song of a single that has a file; `None`: it is no single, not one song, or only the B side.
    pub(super) async fn do_song_there(&self, album: i64) -> Result<Option<String>, ArrError> {
        let v = self.h.get(&format!("/album/{album}"), &[]).await?;
        if !s(&v, "albumType").is_some_and(|t| t.eq_ignore_ascii_case("single")) {
            return Ok(None);
        }
        let title = s(&v, "title").unwrap_or_default();
        let id = album.to_string();
        let v = self.h.get("/track", &[("albumId", &id)]).await?;
        let tracks = v.as_array().ok_or(ArrError::Parse)?;
        let songs = u32::try_from(tracks.len()).unwrap_or(u32::MAX);
        let named = |t: &Value| is_title_song(&s(t, "title").unwrap_or_default(), &title, songs);
        let mut there = tracks.iter().filter(|t| has_file(t));
        let one = there.next();
        if there.next().is_some() || (tracks.iter().any(named) && !one.is_some_and(named)) {
            return Ok(None);
        }
        Ok(one
            .and_then(|t| s(t, "foreignRecordingId"))
            .filter(|r| !r.is_empty()))
    }

    pub(super) async fn do_song_files(&self, download: String) -> Result<Vec<SongFile>, ArrError> {
        let v = self
            .h
            .get(
                "/manualimport",
                &[
                    ("downloadId", &download),
                    ("filterExistingFiles", "false"),
                    ("replaceExistingFiles", "false"),
                ],
            )
            .await?;
        Ok(v.as_array()
            .ok_or(ArrError::Parse)?
            .iter()
            // Lidarr also names what lies in the album's folder already ("additional"). That is no part of the download, and
            // taking it would move it away from where it belongs.
            .filter(|f| {
                f.get("additionalFile").and_then(Value::as_bool) != Some(true)
                    && s(f, "downloadId").is_some_and(|d| d.eq_ignore_ascii_case(&download))
            })
            .filter_map(|f| {
                let tags = f.get("audioTags").unwrap_or(&Value::Null);
                let text = |k: &str| s(tags, k).unwrap_or_default();
                let mut why = f
                    .get("rejections")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|r| s(r, "reason"));
                Some(SongFile {
                    path: s(f, "path").filter(|p| !p.is_empty())?,
                    title: text("title"),
                    artist: text("artistTitle"),
                    album: text("albumTitle"),
                    length_ms: s(tags, "duration").as_deref().map_or(0, span_ms),
                    quality: f.get("quality").cloned().unwrap_or(Value::Null),
                    weight: number(f, "qualityWeight"),
                    flags: number(f, "indexerFlags"),
                    held_up: why.find(|r| {
                        let r = r.to_lowercase();
                        HELD_UP.iter().any(|h| r.contains(h))
                    }),
                })
            })
            .collect())
    }

    /// The songs of an artist Lidarr has files of.
    pub(super) async fn do_songs_held(&self, artist: i64) -> Result<Vec<SongFile>, ArrError> {
        let id = artist.to_string();
        let v = self.h.get("/track", &[("artistId", &id)]).await?;
        let there: Vec<&Value> = v
            .as_array()
            .ok_or(ArrError::Parse)?
            .iter()
            .filter(|t| number(t, "trackFileId") > 0)
            .collect();
        if there.is_empty() {
            return Ok(Vec::new());
        }
        let files = self.h.get("/trackfile", &[("artistId", &id)]).await?;
        let albums = self.h.get("/album", &[("artistId", &id)]).await?;
        let find = |l: &Value, id: i64, k: &str| {
            let mut l = l.as_array().into_iter().flatten();
            l.find(|x| number(x, "id") == id).and_then(|x| s(x, k))
        };
        Ok(there
            .into_iter()
            .map(|t| SongFile {
                path: find(&files, number(t, "trackFileId"), "path").unwrap_or_default(),
                title: s(t, "title").unwrap_or_default(),
                album: find(&albums, number(t, "albumId"), "title").unwrap_or_default(),
                length_ms: u64::try_from(number(t, "duration")).unwrap_or(0),
                ..SongFile::default()
            })
            .filter(|f| !f.path.is_empty())
            .collect())
    }

    /// The file at a place and its recording (empty: nobody knows).
    pub(super) async fn do_song_at(
        &self,
        release: i64,
        track: i64,
    ) -> Result<Option<(String, String)>, ArrError> {
        let id = release.to_string();
        let v = self.h.get("/track", &[("albumReleaseId", &id)]).await?;
        let mut l = v.as_array().ok_or(ArrError::Parse)?.iter();
        let Some(t) = l.find(|t| number(t, "id") == track && number(t, "trackFileId") > 0) else {
            return Ok(None);
        };
        let file = number(t, "trackFileId");
        let v = self.h.get(&format!("/trackfile/{file}"), &[]).await?;
        let path = s(&v, "path").ok_or(ArrError::Parse)?;
        Ok(Some((path, s(t, "foreignRecordingId").unwrap_or_default())))
    }

    /// The place of the song has a file. What else is on the single says nothing.
    async fn song_has_file(&self, t: &TakeSong) -> Result<bool, ArrError> {
        let id = t.release.to_string();
        let v = self.h.get("/track", &[("albumReleaseId", &id)]).await?;
        let mut l = v.as_array().ok_or(ArrError::Parse)?.iter();
        Ok(l.any(|x| number(x, "id") == t.track && has_file(x)))
    }

    /// `false`: Lidarr is through with it and the song has no file.
    pub(super) async fn do_take_song(&self, t: TakeSong) -> Result<bool, ArrError> {
        // Somebody may have been faster: nothing that has a file gets another one.
        if self.song_has_file(&t).await? {
            return Ok(true);
        }
        let body = json!({
            "name": "ManualImport",
            "importMode": "auto",
            "replaceExistingFiles": false,
            "files": [{
                "path": t.path,
                "artistId": t.artist,
                "albumId": t.album,
                "albumReleaseId": t.release,
                "trackIds": [t.track],
                "quality": t.quality,
                "indexerFlags": t.flags,
                "downloadId": t.download,
                "disableReleaseSwitching": false,
            }],
        });
        let command = self.command(body).await?.ok_or(ArrError::Parse)?;
        for _ in 0..30 {
            let c = self.h.get(&format!("/command/{command}"), &[]).await?;
            if !s(&c, "status").is_some_and(|t| t == "queued" || t == "started") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        self.song_has_file(&t).await
    }
}
