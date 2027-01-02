//! Keeps the songs of a chart in the library: what is missing is asked for like anything else, a few
//! a day, through the Lidarr that is connected. Off until an administrator picks a chart. Nothing is
//! ever deleted here, and what was asked for once is never asked for again.

use std::collections::HashSet;

use engine_domain::music_requests::{ChartRange, OutSong, SongCatalog, song_key};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id, Result, SettingRepo};
use serde::{Deserialize, Serialize};

use super::lidarr::Stored;
use super::{MusicRequests, NewMusicRequest};
use crate::Actor;

const KEY: &str = "music_requests.charts";
const STATE_KEY: &str = "music_requests.charts.state";
/// New requests of one day, and how many may be on their way at once.
const A_DAY: usize = 10;
/// That much stays free where Lidarr puts the music.
const LEFT_FREE: i64 = 20_000_000_000;
const DAY_MS: i64 = 86_400_000;
/// After a source or Lidarr did not answer.
const LATER_MS: i64 = 15 * 60_000;
/// Songs remembered as asked for: years of charts.
const ASKED_MAX: usize = 5000;
const NO_ROOM: &str = "Zu wenig freier Speicher.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChartsInput {
    /// `null`: off.
    pub range: Option<ChartRange>,
    /// The first so many songs of the chart.
    pub count: usize,
    /// A quality profile of the Lidarr for artists that come in with a chart; `null`: the one of
    /// every other request.
    #[serde(default)]
    pub quality_profile_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartsView {
    #[serde(flatten)]
    pub wish: ChartsInput,
    /// How many songs came this way.
    pub brought: usize,
    /// Why nothing more is asked for right now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    wish: ChartsInput,
    /// Whose requests they are.
    by: Id,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    next_at: i64,
    /// Recording ids, oldest first.
    asked: Vec<String>,
    requests: Vec<Id>,
    note: Option<String>,
}

fn read<T: serde::de::DeserializeOwned>(s: &dyn SettingRepo, key: &str) -> Result<Option<T>> {
    Ok(s.get(key)?.and_then(|v| serde_json::from_value(v).ok()))
}

/// This request was made for a chart: nobody waits for it, so nobody is told.
pub fn asked_by_charts(settings: &dyn SettingRepo, request: Id) -> bool {
    read::<Kept>(settings, STATE_KEY)
        .ok()
        .flatten()
        .is_some_and(|k| k.requests.contains(&request))
}

impl MusicRequests {
    fn charts_saved(&self) -> Result<Option<Saved>> {
        read(&*self.c.settings, KEY)
    }

    fn charts_kept(&self) -> Result<Kept> {
        Ok(read(&*self.c.settings, STATE_KEY)?.unwrap_or_default())
    }

    fn charts_note(&self, k: &Kept) -> Result<()> {
        let v = serde_json::to_value(k).map_err(|e| EngineError::Db(e.to_string()))?;
        self.c.settings.set(STATE_KEY, v, self.now())
    }

    pub fn charts_get(&self, a: &Actor) -> Result<ChartsView> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let wish = self.charts_saved()?.map_or(
            ChartsInput {
                range: None,
                count: 25,
                quality_profile_id: None,
            },
            |s| s.wish,
        );
        let k = self.charts_kept()?;
        let brought = k.requests.iter().filter(|i| {
            let r = self.c.repo.get(**i);
            r.is_ok_and(|r| r.state == RequestState::Available)
        });
        Ok(ChartsView {
            brought: brought.count(),
            note: k.note.clone().filter(|_| wish.range.is_some()),
            wish,
        })
    }

    pub fn charts_save(&self, a: &Actor, wish: ChartsInput) -> Result<ChartsView> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if !(1..=50).contains(&wish.count) {
            return Err(EngineError::invalid("count", "1 to 50"));
        }
        if wish.quality_profile_id.is_some_and(|p| p <= 0) {
            return Err(EngineError::invalid("qualityProfileId", "a profile"));
        }
        let saved = serde_json::to_value(Saved { wish, by: a.id })
            .map_err(|e| EngineError::Db(e.to_string()))?;
        self.c.settings.set(KEY, saved, self.now())?;
        // The limit of the day holds on: pressing around does not ask for more.
        let mut k = self.charts_kept()?;
        k.note = None;
        self.charts_note(&k)?;
        self.charts_get(a)
    }

    /// The connection as this request uses it: what a chart brings in may have its own quality.
    pub(super) fn charts_quality(&self, mut cfg: Stored, request: Id) -> Stored {
        if let Ok(Some(s)) = self.charts_saved()
            && let Some(p) = s.wish.quality_profile_id
            && asked_by_charts(&*self.c.settings, request)
        {
            cfg.quality_profile_id = p;
        }
        cfg
    }

    /// Whose requests they are: who switched it on, else another administrator.
    fn charts_actor(&self, by: Id) -> Result<Option<Actor>> {
        let admin = |u: &engine_domain::User| u.policy.is_administrator && !u.policy.is_disabled;
        let id = match self.c.users.get(by)?.filter(admin) {
            Some(u) => Some(u.id),
            None => self.c.users.list()?.iter().find(|u| admin(u)).map(|u| u.id),
        };
        Ok(id.map(|id| Actor { id, admin: true }))
    }

    /// Asks for what is missing of the chart, once a day. Answers how many songs that were.
    pub async fn charts_run(&self, source: &dyn SongCatalog) -> Result<usize> {
        let now = self.now();
        let Some(saved) = self.charts_saved()? else {
            return Ok(0);
        };
        let Some(range) = saved.wish.range else {
            return Ok(0);
        };
        let mut k = self.charts_kept()?;
        if now < k.next_at || !self.enabled() || !self.lidarr_live() {
            return Ok(0);
        }
        let Some(actor) = self.charts_actor(saved.by)? else {
            return Ok(0);
        };
        k.next_at = now + LATER_MS;
        k.note = match self.charts_room().await {
            Ok(true) => None,
            Ok(false) => Some(NO_ROOM.into()),
            Err(note) => Some(note),
        };
        if k.note.is_some() {
            self.charts_note(&k)?;
            return Ok(0);
        }
        // An empty chart is a source that is down.
        let Some(mut songs) = source.charts(range).await.ok().filter(|l| !l.is_empty()) else {
            self.charts_note(&k)?;
            return Ok(0);
        };
        songs.truncate(saved.wish.count);
        // Switched off or changed while the source was asked.
        if self.charts_saved()?.map(|s| s.wish) != Some(saved.wish) {
            return Ok(0);
        }
        let open = k.requests.iter().filter(|i| {
            let r = self.c.repo.get(**i);
            r.is_ok_and(|r| matches!(r.state, RequestState::Approved | RequestState::Processing))
        });
        let room = A_DAY.saturating_sub(open.count());
        let asked: HashSet<String> = k.asked.iter().cloned().collect();
        let flags = self.flag_songs(&actor, &songs);
        let wanted = songs.iter().zip(flags).filter_map(|(s, f)| {
            let ask = f
                .ask
                .filter(|_| f.requested.is_none() && f.coming.is_none())?;
            (fits(s) && !asked.contains(&s.mbid) && !self.charts_there(s)).then_some((s, ask))
        });
        let mut n = 0;
        for (song, ask) in wanted.take(room) {
            let new = NewMusicRequest {
                kind: ask.kind,
                mbid: ask.mbid,
                title: ask.title,
                artist: ask.artist,
            };
            let (r, made) = self.make(&actor, new, None)?;
            k.asked.push(song.mbid.clone());
            if made {
                k.requests.push(r.id);
                n += 1;
            }
            // Before anybody hears of it: the quality and the silence hang on it.
            self.charts_note(&k)?;
            if made {
                self.announce(r.id);
            }
        }
        let cut = |l: usize| l.saturating_sub(ASKED_MAX);
        k.asked.drain(..cut(k.asked.len()));
        k.requests.drain(..cut(k.requests.len()));
        k.next_at = now + DAY_MS;
        self.charts_note(&k)?;
        Ok(n)
    }

    /// Is there room in the folder Lidarr puts new music in?
    async fn charts_room(&self) -> std::result::Result<bool, String> {
        let free = self.lidarr_free().await?;
        Ok(free.is_some_and(|f| f >= LEFT_FREE))
    }

    /// A song of this name by one of these people is in the library, whatever ids its file has.
    fn charts_there(&self, song: &OutSong) -> bool {
        let Some(w) = &self.lidarr else { return false };
        let title = song_key(&song.title);
        Self::songs_like(w, &song.title).iter().any(|t| {
            let by = song_key(&t.artist);
            song_key(&t.title) == title && song.artists.iter().any(|p| song_key(&p.name) == by)
        })
    }
}

/// A single or an EP brings it. Twelve songs for the sake of one are not asked for by themselves.
fn fits(song: &OutSong) -> bool {
    let kind = |r: &engine_domain::music_requests::SongRelease| {
        let t = r.primary_type.as_deref().unwrap_or_default();
        r.grade < 2 && (t.eq_ignore_ascii_case("single") || t.eq_ignore_ascii_case("ep"))
    };
    song.on.as_ref().is_some_and(kind)
}
