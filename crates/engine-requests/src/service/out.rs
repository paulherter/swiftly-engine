//! What was asked for and is not out yet: a film by its release, a season by its first episode. A request says so with the day,
//! wherever it is shown, instead of a search nobody can see the end of. The days come with the title from TMDB; for a film Radarr
//! holds back, its own word on the release it waits for. One settings row (`requests.out`: "movie 603" -> the days), so a list of
//! requests costs no question; cleaned and read again with the queue.

use std::collections::BTreeMap;

use engine_domain::requests::{Request, RequestKind, RequestState, TitleDetail};
use engine_domain::{Result, SettingRepo};
use serde::{Deserialize, Serialize};

use super::Requests;
use super::rows::day_of;

const OUT_KEY: &str = "requests.out";
/// Days move: they are read again so often.
const RENEW_MS: i64 = 12 * 3_600_000;
/// Without an answer the title rests so long.
const REST_MS: i64 = 3_600_000;
/// So many titles in one round: a move from Seerr may bring hundreds.
const PER_ROUND: usize = 5;

/// What is known of one title. A day is `yyyy-mm-dd`, or empty when only that it is not out is known.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Days {
    /// When TMDB is asked again (Unix ms).
    until: i64,
    /// The release of a film.
    film: Option<String>,
    /// First day of the seasons of a show that were not out.
    seasons: BTreeMap<u32, String>,
    /// Radarr holds the film back until this day.
    held: Option<String>,
}

/// Not out yet, and the day it comes out when that is known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotOut {
    pub on: Option<String>,
}

/// What of a request is not out yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ahead {
    /// Everything it still waits for; of a show the first day of all.
    pub whole: Option<NotOut>,
    pub seasons: BTreeMap<u32, NotOut>,
}

/// `None`: it is out.
fn ahead(day: &str, today: &str) -> Option<NotOut> {
    (day.is_empty() || day > today).then(|| NotOut {
        on: (!day.is_empty()).then(|| day.to_owned()),
    })
}

fn key(kind: RequestKind, tmdb: i64) -> String {
    format!("{} {tmdb}", kind.as_str())
}

/// It still waits for something.
fn waits(state: RequestState) -> bool {
    matches!(
        state,
        RequestState::Pending
            | RequestState::Approved
            | RequestState::Processing
            | RequestState::PartiallyAvailable
    )
}

fn ahead_of(r: &Request, all: &BTreeMap<String, Days>, today: &str) -> Ahead {
    let days = r.tmdb_id.and_then(|id| all.get(&key(r.kind, id)));
    let Some(days) = days.filter(|_| waits(r.state)) else {
        return Ahead::default();
    };
    if r.kind == RequestKind::Movie {
        let of = |d: &Option<String>| d.as_deref().and_then(|d| ahead(d, today));
        let (held, film) = (of(&days.held), of(&days.film));
        // Radarr's day is the one that is waited for; without one the release stands.
        let whole = held.clone().filter(|h| h.on.is_some()).or(film).or(held);
        return Ahead {
            whole,
            ..Ahead::default()
        };
    }
    let open: Vec<u32> = r
        .seasons
        .iter()
        .filter(|s| waits(s.state) && s.state != RequestState::PartiallyAvailable)
        .map(|s| s.season)
        .collect();
    let seasons: BTreeMap<u32, NotOut> = open
        .iter()
        .filter_map(|n| Some((*n, ahead(days.seasons.get(n)?, today)?)))
        .collect();
    let whole = (!open.is_empty() && seasons.len() == open.len()).then(|| NotOut {
        on: seasons.values().filter_map(|s| s.on.clone()).min(),
    });
    Ahead { whole, seasons }
}

fn stored(settings: &dyn SettingRepo) -> BTreeMap<String, Days> {
    let row = settings.get(OUT_KEY).ok().flatten();
    row.and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Is what a request still waits for not out yet? For who has only the stores (the notices).
pub fn not_out(settings: &dyn SettingRepo, r: &Request, now: i64) -> Option<NotOut> {
    ahead_of(r, &stored(settings), &day_of(now)).whole
}

impl Requests {
    fn days(&self) -> BTreeMap<String, Days> {
        stored(&*self.c.settings)
    }

    fn save_days(&self, all: &BTreeMap<String, Days>) {
        if let Ok(v) = serde_json::to_value(all) {
            let _ = self.c.settings.set(OUT_KEY, v, self.now());
        }
    }

    /// What of each request is not out yet, in the order of the rows.
    pub fn ahead(&self, rows: &[Request]) -> Vec<Ahead> {
        let (all, today) = (self.days(), day_of(self.now()));
        rows.iter().map(|r| ahead_of(r, &all, &today)).collect()
    }

    pub(super) fn not_out_yet(&self, r: &Request) -> bool {
        self.ahead(std::slice::from_ref(r))[0].whole.is_some()
    }

    /// The days of a title, as it was just read. Only of titles somebody asked for.
    pub(super) fn note_days(&self, d: &TitleDetail) {
        let (kind, today) = (d.card.kind, day_of(self.now()));
        let mut all = self.days();
        let k = key(kind, d.card.tmdb_id);
        let was = all.get(&k).cloned().unwrap_or_default();
        let mut now = Days {
            until: self.now() + RENEW_MS,
            held: was.held.clone(),
            ..Days::default()
        };
        if kind == RequestKind::Movie {
            now.film = d.card.release_date.clone().filter(|day| *day > today);
        } else {
            now.seasons = d
                .seasons
                .iter()
                .chain(d.specials.as_ref())
                .filter_map(|s| match s.air_date.as_deref().filter(|d| !d.is_empty()) {
                    Some(day) => (day > today.as_str()).then(|| (s.number, day.to_owned())),
                    None => (s.episodes == 0).then(|| (s.number, String::new())),
                })
                .collect();
        }
        let other = (&was.film, &was.seasons) != (&now.film, &now.seasons);
        all.insert(k, now);
        self.save_days(&all);
        if other {
            self.tell(kind, d.card.tmdb_id);
        }
    }

    /// What Radarr says of a film it was asked for: held back until a day, or not.
    pub(super) fn note_held(&self, r: &Request, held: Option<Option<String>>) {
        let Some(tmdb) = r.tmdb_id else { return };
        let held = held.map(Option::unwrap_or_default);
        let mut all = self.days();
        let k = key(r.kind, tmdb);
        if all.get(&k).and_then(|d| d.held.as_ref()) == held.as_ref() {
            return;
        }
        all.entry(k).or_default().held = held;
        self.save_days(&all);
        self.tell(r.kind, tmdb);
    }

    /// The pages that show the title hear of the new day.
    fn tell(&self, kind: RequestKind, tmdb: i64) {
        for is_4k in [false, true] {
            for r in self
                .c
                .repo
                .find_active_all(kind, tmdb, is_4k)
                .unwrap_or_default()
            {
                self.emit(r.id);
            }
        }
    }

    /// The titles whose days are due. Those nobody waits for any more leave the row.
    fn days_due(&self) -> Result<Vec<(RequestKind, i64)>> {
        let mut titles: Vec<_> = self
            .c
            .repo
            .open()?
            .into_iter()
            .filter(|r| waits(r.state))
            .filter_map(|r| Some((r.kind, r.tmdb_id?)))
            .collect();
        let mut all = self.days();
        let before = all.len();
        for k in all.keys().cloned().collect::<Vec<_>>() {
            if titles.iter().any(|(kind, id)| k == key(*kind, *id)) {
                continue;
            }
            // Requests that wait for a yes are not among the open ones.
            let of = [RequestKind::Movie, RequestKind::Tv]
                .into_iter()
                .find_map(|x| Some((x, k.strip_prefix(x.as_str())?.trim().parse().ok()?)));
            let asked = |(kind, id): &(RequestKind, i64)| {
                [false, true].into_iter().any(|is_4k| {
                    let l = self.c.repo.find_active_all(*kind, *id, is_4k);
                    l.map_or(true, |l| l.iter().any(|r| waits(r.state)))
                })
            };
            match of.filter(asked) {
                Some(title) => titles.push(title),
                None => {
                    all.remove(&k);
                }
            }
        }
        if all.len() != before {
            self.save_days(&all);
        }
        let now = self.now();
        titles.sort_unstable_by_key(|(k, id)| (k.as_str(), *id));
        titles.dedup();
        titles.retain(|(k, id)| all.get(&key(*k, *id)).is_none_or(|d| d.until <= now));
        titles.truncate(PER_ROUND);
        Ok(titles)
    }

    /// One round of reading the days again.
    pub(super) async fn renew_days(&self) -> Result<()> {
        if self.c.discover.is_none() {
            return Ok(());
        }
        for (kind, id) in self.blocking(|s| s.days_due()).await? {
            match self.title(kind, id).await {
                Ok(d) => self.blocking(move |s| s.note_days(&d)).await,
                Err(_) => {
                    self.blocking(move |s| {
                        let mut all = s.days();
                        all.entry(key(kind, id)).or_default().until = s.now() + REST_MS;
                        s.save_days(&all);
                    })
                    .await;
                }
            }
        }
        Ok(())
    }
}
