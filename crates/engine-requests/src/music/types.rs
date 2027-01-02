//! Whether a requested release is an album, an EP or a single. A request carries only its number, so
//! the word is asked for once, of Lidarr or MusicBrainz, and kept.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use engine_domain::Id;
use engine_domain::music_requests::{MusicCatalog, MusicRequest, MusicRequestKind};
use engine_domain::requests::RequestState;

use super::MusicRequests;
use super::stuck::day;

const TYPES_KEY: &str = "music.release_types";
const COVERS_KEY: &str = "music.song_covers";
/// Release group to the day it comes out (`yyyy-mm-dd`), only of those that were not out when their type was learned.
const DAYS_KEY: &str = "music.release_days";
const TYPES_MAX: usize = 5000;
/// How many are asked for in one go, and how long one that nobody could tell is left alone.
const AT_ONCE: usize = 20;
const PAUSE: Duration = Duration::from_secs(10 * 60);
const PATIENCE: Duration = Duration::from_secs(8);

impl MusicRequests {
    /// Release group to `Album`, `EP` or `Single`.
    fn types(&self) -> HashMap<String, String> {
        let kept = self.c.settings.get(TYPES_KEY).ok().flatten();
        kept.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// The type of every requested release that is known.
    pub fn release_types(&self, rows: &[MusicRequest]) -> HashMap<Id, String> {
        if !rows.iter().any(|r| r.kind == MusicRequestKind::Album) {
            return HashMap::new();
        }
        let known = self.types();
        rows.iter()
            .filter(|r| r.kind == MusicRequestKind::Album)
            .filter_map(|r| Some((r.id, known.get(&r.mbid.to_ascii_lowercase())?.clone())))
            .collect()
    }

    fn days(&self) -> HashMap<String, String> {
        let kept = self.c.settings.get(DAYS_KEY).ok().flatten();
        kept.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// The day each requested album comes out, as long as that lies ahead and nothing of it is here.
    /// The picture the song had where it was asked for, until it is known which release brings it. Only our own route for covers.
    pub fn note_cover(&self, id: Id, cover: &str) {
        let own = ["release/", "release-group/"].iter().any(|kind| {
            let path = cover.strip_prefix("/swiftly/v1/music/cover/");
            let mbid = path.and_then(|p| p.strip_prefix(kind));
            mbid.is_some_and(super::valid_mbid)
        });
        if !own {
            return;
        }
        let mut all = self.song_covers();
        if all.len() >= TYPES_MAX {
            all.clear();
        }
        all.insert(id.to_string(), cover.to_owned());
        if let Ok(v) = serde_json::to_value(all) {
            let _ = self.c.settings.set(COVERS_KEY, v, self.now());
        }
    }
    /// By request; see [`Self::note_cover`].
    pub fn song_covers(&self) -> HashMap<String, String> {
        let kept = self.c.settings.get(COVERS_KEY).ok().flatten();
        kept.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub fn release_days(&self, rows: &[MusicRequest]) -> HashMap<Id, String> {
        let waits = |r: &&MusicRequest| {
            r.kind == MusicRequestKind::Album
                && matches!(r.state, RequestState::Approved | RequestState::Processing)
        };
        if !rows.iter().any(|r| waits(&r)) {
            return HashMap::new();
        }
        let (known, today) = (self.days(), day(self.now()));
        rows.iter()
            .filter(waits)
            .filter_map(|r| Some((r.id, known.get(&r.mbid.to_ascii_lowercase())?.clone())))
            .filter(|(_, day)| *day > today)
            .collect()
    }

    fn note_day(&self, mbid: &str, out: Option<String>) {
        let today = day(self.now());
        let Some(out) = out.filter(|d| d.len() == 10 && *d > today) else {
            return;
        };
        let mut all = self.days();
        all.retain(|_, d| *d > today);
        all.insert(mbid.to_owned(), out);
        if let Ok(v) = serde_json::to_value(all) {
            let _ = self.c.settings.set(DAYS_KEY, v, self.now());
        }
    }

    /// The type of some of these is not known, and nobody asked for it a moment ago.
    pub fn lacks_types(&self, rows: &[MusicRequest]) -> bool {
        !self.open_types(rows).is_empty()
    }

    fn open_types(&self, rows: &[MusicRequest]) -> Vec<String> {
        let known = self.types();
        let asked = self.typed.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = HashSet::new();
        rows.iter()
            .filter(|r| r.kind == MusicRequestKind::Album)
            .map(|r| r.mbid.to_ascii_lowercase())
            .filter(|m| !known.contains_key(m))
            .filter(|m| asked.get(m).is_none_or(|at| at.elapsed() >= PAUSE))
            .filter(|m| seen.insert(m.clone()))
            .take(AT_ONCE)
            .collect()
    }

    /// Finds out the types [`Self::lacks_types`] speaks of. Whoever shows the list need not wait for it.
    pub async fn learn_types(&self, cat: Option<&dyn MusicCatalog>, rows: &[MusicRequest]) {
        let open = self.open_types(rows);
        {
            let mut asked = self.typed.lock().unwrap_or_else(|e| e.into_inner());
            asked.retain(|_, at| at.elapsed() < PAUSE);
            asked.extend(open.iter().map(|m| (m.clone(), Instant::now())));
        }
        for mbid in open {
            let (mut found, mut out) = (None, None);
            if let Some((_, api)) = self.lidarr_open()
                && let Ok(Ok(Some(a))) =
                    tokio::time::timeout(PATIENCE, api.album_facts(&mbid)).await
            {
                (found, out) = (a.primary_type, a.release_date);
            }
            if found.is_none()
                && let Some(c) = cat
                && let Ok(Ok(Some(d))) = tokio::time::timeout(PATIENCE, c.album_detail(&mbid)).await
            {
                (found, out) = (d.album.primary_type, out.or(d.album.release_date));
            }
            let _one = self.typing.lock().await;
            self.note_day(&mbid, out);
            let Some(word) = found else { continue };
            let mut all = self.types();
            if all.len() >= TYPES_MAX {
                all.clear();
            }
            all.insert(mbid, word);
            if let Ok(v) = serde_json::to_value(all) {
                let _ = self.c.settings.set(TYPES_KEY, v, self.now());
            }
        }
    }
}
