//! Songs, albums and artists that sound alike, from what the background job heard in the files
//! (`engine_domain::soundprint`, `engine-server/src/soundprint.rs`). The whole library stands in
//! memory as a small index; the radio and "similar" ask it, and everything it names still goes
//! through the list that knows who may see what.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use engine_domain::soundprint::{Near, SoundIndex, SoundRepo};
use engine_domain::{Id, ItemKind, ItemQuery, Result};

use crate::music_mix::{Cand, RADIO_MAX, rank_radio};
use crate::settings::Key;
use crate::{Core, Session};

/// Up to so many songs the index is read anew in place and a radio looks at every song of the
/// person. Above it a shortlist is made first and the index is renewed behind the answer.
pub const SMALL: usize = 5_000;
/// How often a big library is looked at for new songs.
const RECHECK: Duration = Duration::from_secs(60);
/// Most seed tracks read for one answer over the shortlist.
const SEEDS_MAX: usize = 200;
type Stamp = (i64, i64, i64);

struct Loaded {
    stamp: Stamp,
    looked: Instant,
    index: Arc<SoundIndex>,
}

/// The songs-that-sound-alike state of the core.
#[derive(Default)]
pub struct SoundState {
    pub(crate) repo: Option<Arc<dyn SoundRepo>>,
    loaded: Mutex<Option<Loaded>>,
    /// A renewal behind an answer is on its way.
    renewing: AtomicBool,
}

/// Two orders become one: what stands high in both comes first.
fn merged(a: Vec<Id>, b: Vec<Id>) -> Vec<Id> {
    let mut score: HashMap<Id, f32> = HashMap::new();
    for list in [&a, &b] {
        for (i, id) in list.iter().enumerate() {
            *score.entry(*id).or_insert(0.0) += 1.0 / (20.0 + i as f32);
        }
    }
    let mut seen = HashSet::new();
    let mut out: Vec<Id> = a.into_iter().chain(b).filter(|i| seen.insert(*i)).collect();
    out.sort_by(|x, y| score[y].total_cmp(&score[x]));
    out
}

/// A radio that is asked for.
pub(crate) struct Wanted<'a> {
    pub seeds: &'a [Id],
    /// The first seed plays first.
    pub seed_first: bool,
    pub exclude: &'a [Id],
    pub limit: usize,
    pub offset: usize,
}

impl Core {
    /// What the songs sound like. Call right after construction.
    pub fn with_music_sound(mut self, repo: Arc<dyn SoundRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.sound.repo = Some(repo);
        }
        self
    }

    /// Whether the job may listen to the songs and the radio goes by it (an unreadable value is off).
    pub fn music_sound_enabled(&self) -> bool {
        self.settings().get_bool(Key::MusicSound).unwrap_or(false)
    }

    /// Administrators only; logged.
    pub fn set_music_sound(&self, s: &Session, on: bool) -> Result<bool> {
        self.require_admin(s)?;
        self.settings().set_bool(Key::MusicSound, on, self.now())?;
        self.audit(s, "music-sound", &on);
        Ok(on)
    }

    /// Reads the index anew when songs or descriptions came or went.
    pub fn refresh_music_sound(&self) -> Result<()> {
        let Some(repo) = &self.inner.sound.repo else {
            return Ok(());
        };
        let stamp = repo.stamp()?;
        let same = |l: &mut Loaded| {
            l.looked = Instant::now();
            l.stamp == stamp
        };
        let lock = || {
            let l = self.inner.sound.loaded.lock();
            l.unwrap_or_else(PoisonError::into_inner)
        };
        if lock().as_mut().is_some_and(same) {
            return Ok(());
        }
        let index = Arc::new(SoundIndex::build(repo.songs()?));
        *lock() = Some(Loaded {
            stamp,
            looked: Instant::now(),
            index,
        });
        Ok(())
    }

    /// The index, `None` without the repo or with the switch off. A big library answers with what
    /// it has while it reads anew.
    pub fn music_sound_index(&self) -> Option<Arc<SoundIndex>> {
        self.inner.sound.repo.as_ref()?;
        if !self.music_sound_enabled() {
            return None;
        }
        let held = || {
            let l = self.inner.sound.loaded.lock();
            let l = l.unwrap_or_else(PoisonError::into_inner);
            l.as_ref().map(|l| (l.looked, Arc::clone(&l.index)))
        };
        if let Some((looked, index)) = held()
            && index.len() > SMALL
        {
            let state = &self.inner.sound;
            if looked.elapsed() > RECHECK && !state.renewing.swap(true, Ordering::SeqCst) {
                let core = self.clone();
                let started = std::thread::Builder::new()
                    .name("music-sound-index".into())
                    .spawn(move || {
                        core.renewed();
                        core.inner.sound.renewing.store(false, Ordering::SeqCst);
                    });
                if started.is_err() {
                    state.renewing.store(false, Ordering::SeqCst);
                }
            }
            return Some(index);
        }
        self.renewed();
        held().map(|h| h.1)
    }

    fn renewed(&self) {
        if let Err(e) = self.refresh_music_sound() {
            tracing::warn!(error = %e, "songs that sound alike: the index can not be read");
        }
    }

    /// Joins the neighbours by sound of a song, album or artist into `ids` (what shares genres,
    /// tags and people with it, best first), at most `n` of them.
    pub(crate) fn with_sound_neighbours(
        &self,
        kind: ItemKind,
        id: Id,
        ids: Vec<Id>,
        n: usize,
    ) -> Vec<Id> {
        if !matches!(kind, ItemKind::Track | ItemKind::Album | ItemKind::Artist) {
            return ids;
        }
        let Some(index) = self.music_sound_index() else {
            return ids;
        };
        let near = match kind {
            ItemKind::Track => index.near_track(id, n),
            ItemKind::Album => index.near_album(id, n),
            _ => index.near_artist(id, n),
        };
        if near.is_empty() {
            return ids;
        }
        let all = merged(ids, near);
        match kind {
            ItemKind::Track => index.mixed(all),
            _ => all,
        }
    }

    /// The radio over `seeds`: gathers what the person may hear and ranks it. In a big library the
    /// index names the songs worth a look first, so that an answer does not read all of them.
    pub(crate) fn radio_from(&self, s: &Session, w: &Wanted<'_>) -> Result<Vec<Id>> {
        let limit = w.limit.clamp(1, RADIO_MAX);
        let index = self.music_sound_index();
        let big = index.as_ref().filter(|i| i.len() > SMALL);
        let wanted: HashSet<Id> = w.seeds.iter().copied().collect();
        let seeds_in = |pool: &[Cand]| -> Vec<Cand> {
            pool.iter()
                .filter(|c| wanted.contains(&c.id))
                .cloned()
                .collect()
        };
        let mut found = None;
        if let Some(index) = big {
            let step = w.seeds.len().div_ceil(SEEDS_MAX).max(1);
            let some: Vec<Id> = w.seeds.iter().copied().step_by(step).collect();
            let seeds = self.cands(s, &some, index)?;
            if !seeds.is_empty() {
                let (ex, hints) =
                    self.radio_inputs(s, &seeds, index.len(), w.exclude, limit, w.offset);
                let near = Near {
                    seeds: &some,
                    related: Some(&hints.related),
                    together: Some(&hints.colisten),
                    exclude: Some(&ex),
                };
                let size = (limit * 8).clamp(400, 2_000);
                let short = index.shortlist(&near, size, (limit / 4).max(4));
                let pool = self.cands(s, &short, index)?;
                // Somebody who may see only a little of the library gets the long way.
                if pool.len() >= limit * 2 {
                    found = Some((seeds, Arc::new(pool), ex, hints));
                }
            }
        }
        let (seeds, pool, ex, mut hints) = match found {
            Some(f) => f,
            None => {
                let pool = self.music_pool(s)?;
                let seeds = seeds_in(&pool);
                if seeds.is_empty() {
                    return Ok(Vec::new());
                }
                let (ex, hints) =
                    self.radio_inputs(s, &seeds, pool.len(), w.exclude, limit, w.offset);
                (seeds, pool, ex, hints)
            }
        };
        if let Some(index) = &index {
            let ids: Vec<Id> = seeds.iter().map(|c| c.id).collect();
            hints.sound = index.likeness(&ids, pool.iter().map(|c| c.id));
            hints.copies = index.copies(&ids, pool.iter().map(|c| c.id));
        }
        let rng = u64::try_from(self.now()).unwrap_or(1) ^ crate::music_mix::hash_id(seeds[0].id);
        Ok(rank_radio(
            &seeds,
            &pool,
            &ex,
            w.seed_first,
            limit,
            rng,
            &hints,
        ))
    }

    /// The tracks of `ids` the person may see, in no order.
    fn cands(&self, s: &Session, ids: &[Id], index: &SoundIndex) -> Result<Vec<Cand>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(ItemQuery::MAX_LIMIT as usize) {
            let q = ItemQuery {
                ids: chunk.to_vec(),
                own_ids: true,
                kinds: vec![ItemKind::Track],
                hide_missing: true,
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            };
            let page = self.items_ex(s, q, false)?;
            out.extend(page.items.iter().map(|v| {
                let mut c = crate::music_mix::cand_of(v, &HashMap::new());
                c.year = c.year.or_else(|| index.year(c.id));
                c
            }));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_in_both_orders_comes_first() {
        let id = |n: u8| Id::from_bytes([n; 16]);
        let got = merged(vec![id(1), id(2), id(3)], vec![id(4), id(3)]);
        assert_eq!(got, [id(3), id(1), id(4), id(2)]);
        assert_eq!(merged(vec![id(2), id(1)], vec![]), [id(2), id(1)]);
    }
}
