//! Similar music from the person's own library and play log: artist neighbours and track
//! co-listening (tables of migration 0049, rebuilt once a day in the night window beside
//! `prepare_music_mixes` and on the first ask when they were never built), the person's recent
//! and early-skipped tracks, and the per-person candidate pool cache that makes a radio call
//! score + sort only. Nothing here asks an outside service; without the repo (tests) every
//! answer is empty and the pool is read fresh each time.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::music_affinity::{AffinityCounts, MusicAffinityRepo};
use engine_domain::{Id, Result};

use crate::music_mix::Cand;
use crate::{Core, Session};

/// How many recent plays count as "played lately".
pub const RECENT_MAX: u32 = 200;
/// A cached pool is dropped after this long even if the stamp did not move (a rating limit or
/// folder access change of the person does not touch the stamp).
const POOL_TTL: Duration = Duration::from_secs(600);
const DAY_MS: i64 = 86_400_000;
const DAY_KEY: &str = "music.affinity.day";

/// What changed the pool: (newest item rev, track count, newest user-data rev).
pub type Stamp = (i64, i64, i64);

type PoolEntry = (Stamp, Instant, Arc<Vec<Cand>>);

/// Per-person candidate pools; one entry each.
#[derive(Default)]
pub struct PoolCache(Mutex<HashMap<Id, PoolEntry>>);

impl PoolCache {
    /// The pool kept for `user` when its stamp is the same and it is young; else `build` runs
    /// (outside the lock) and its result is kept.
    pub fn get_or_build(
        &self,
        user: Id,
        stamp: Stamp,
        build: impl FnOnce() -> Result<Vec<Cand>>,
    ) -> Result<Arc<Vec<Cand>>> {
        if let Ok(m) = self.0.lock()
            && let Some((st, at, pool)) = m.get(&user)
            && *st == stamp
            && at.elapsed() < POOL_TTL
        {
            return Ok(Arc::clone(pool));
        }
        let pool = Arc::new(build()?);
        if let Ok(mut m) = self.0.lock() {
            // Other people's expired pools would stay for good otherwise.
            m.retain(|_, (_, at, _)| at.elapsed() < POOL_TTL);
            m.insert(user, (stamp, Instant::now(), Arc::clone(&pool)));
        }
        Ok(pool)
    }
}

/// The similar-music state of the core.
#[derive(Default)]
pub struct AffinityState {
    pub(crate) repo: Option<Arc<dyn MusicAffinityRepo>>,
    pools: PoolCache,
    /// Held while the tables are rebuilt (one rebuild at a time).
    build: Mutex<()>,
    /// The day of the last rebuild try, kept also when it failed, so a lasting error is tried
    /// once a day and not on every ask or job pass.
    tried_day: AtomicI64,
}

/// What a person played lately and skipped early, for the ranking.
#[derive(Debug, Clone, Default)]
pub struct MusicSignals {
    /// The last (at most 200) distinct tracks the person started.
    pub recent: HashSet<Id>,
    /// Tracks stopped under 20 % of their length in the last 90 days.
    pub skipped: HashSet<Id>,
}

impl Core {
    /// The similar-music tables and lookups. Call right after construction.
    pub fn with_music_affinity(mut self, repo: Arc<dyn MusicAffinityRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.affinity.repo = Some(repo);
        }
        self
    }

    fn built_day(&self) -> Option<i64> {
        self.r()
            .settings
            .get(DAY_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.as_i64())
    }

    fn tried_today(&self) -> bool {
        self.inner.affinity.tried_day.load(Ordering::Relaxed) == self.now().div_euclid(DAY_MS)
    }

    /// Whether the tables were not rebuilt (nor tried) today (false without the repo).
    pub fn music_affinity_stale(&self) -> bool {
        self.inner.affinity.repo.is_some()
            && self.built_day() != Some(self.now().div_euclid(DAY_MS))
            && !self.tried_today()
    }

    /// Rebuilds both tables from the library and the play log now.
    pub fn rebuild_music_affinity(&self) -> Result<AffinityCounts> {
        let _g = self
            .inner
            .affinity
            .build
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rebuild_music_affinity_locked()
    }

    /// The rebuild itself; the caller holds `build`.
    fn rebuild_music_affinity_locked(&self) -> Result<AffinityCounts> {
        let Some(repo) = &self.inner.affinity.repo else {
            return Ok(AffinityCounts::default());
        };
        let now = self.now();
        self.inner
            .affinity
            .tried_day
            .store(now.div_euclid(DAY_MS), Ordering::Relaxed);
        let counts = repo.rebuild(now)?;
        self.r()
            .settings
            .set(DAY_KEY, serde_json::json!(now.div_euclid(DAY_MS)), now)?;
        Ok(counts)
    }

    /// First ask: builds the tables when they never were. Never waits for a rebuild that is
    /// already running (the ask then simply sees empty maps this once); a failed first build is
    /// tried again the next day, not on every ask.
    fn ensure_music_affinity(&self) {
        if self.inner.affinity.repo.is_none() || self.built_day().is_some() || self.tried_today() {
            return;
        }
        if let Ok(_g) = self.inner.affinity.build.try_lock()
            && self.built_day().is_none()
            && !self.tried_today()
            && let Err(e) = self.rebuild_music_affinity_locked()
        {
            tracing::warn!(error = %e, "music affinity: first build failed");
        }
    }

    /// Related artists of the seed artists: artist -> weight 0..1 (the best over the seeds),
    /// the seeds themselves left out.
    pub fn music_related_artists(&self, seeds: &[Id]) -> HashMap<Id, f32> {
        let Some(repo) = &self.inner.affinity.repo else {
            return HashMap::new();
        };
        self.ensure_music_affinity();
        let mut out: HashMap<Id, f32> = HashMap::new();
        for a in seeds {
            match repo.related_artists(*a) {
                Ok(list) => {
                    for (b, w) in list {
                        let e = out.entry(b).or_insert(0.0);
                        *e = e.max(w);
                    }
                }
                Err(e) => tracing::warn!(error = %e, "music affinity: related artists"),
            }
        }
        for a in seeds {
            out.remove(a);
        }
        out
    }

    /// Tracks played with the seed tracks: track -> weight 0..1 (log-scaled, the best over the
    /// seeds), the seeds themselves left out.
    pub fn music_colisten(&self, seeds: &[Id]) -> HashMap<Id, f32> {
        let Some(repo) = &self.inner.affinity.repo else {
            return HashMap::new();
        };
        self.ensure_music_affinity();
        let mut out: HashMap<Id, f32> = HashMap::new();
        for t in seeds {
            match repo.colisten(*t) {
                Ok(list) => {
                    for (b, w) in list {
                        let e = out.entry(b).or_insert(0.0);
                        *e = e.max(w);
                    }
                }
                Err(e) => tracing::warn!(error = %e, "music affinity: co-listen"),
            }
        }
        for t in seeds {
            out.remove(t);
        }
        out
    }

    /// The person's last 200 played tracks and the ones skipped early in the last 90 days.
    pub fn music_user_signals(&self, user: Id) -> MusicSignals {
        let Some(repo) = &self.inner.affinity.repo else {
            return MusicSignals::default();
        };
        let recent = repo
            .recent_tracks(user, RECENT_MAX)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "music affinity: recent tracks");
                Vec::new()
            })
            .into_iter()
            .collect();
        let skipped = repo
            .early_skips(user, self.now())
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "music affinity: early skips");
                Vec::new()
            })
            .into_iter()
            .collect();
        MusicSignals { recent, skipped }
    }

    /// The person's candidate pool, kept until the tracks or the person's play data change.
    /// Without the repo it is read fresh each time.
    pub fn music_pool(&self, s: &Session) -> Result<Arc<Vec<Cand>>> {
        let stamp = self
            .inner
            .affinity
            .repo
            .as_ref()
            .and_then(|r| r.pool_stamp(s.user.id).ok());
        match stamp {
            Some(st) => self
                .inner
                .affinity
                .pools
                .get_or_build(s.user.id, st, || self.mix_pool(s, None)),
            None => Ok(Arc::new(self.mix_pool(s, None)?)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn cand(n: u8) -> Cand {
        Cand {
            id: Id::from_bytes([n; 16]),
            artist: None,
            artist_name: None,
            genres: Vec::new(),
            year: None,
            play_count: 0,
            favorite: false,
            last_played_at: None,
            added_at: 0,
            album: None,
            rating: None,
            skipped_recent: false,
        }
    }

    #[test]
    fn expired_pools_of_other_people_are_dropped_on_insert() {
        let cache = PoolCache::default();
        let (u1, u2) = (Id::from_bytes([1; 16]), Id::from_bytes([2; 16]));
        let old = Instant::now()
            .checked_sub(POOL_TTL * 2)
            .expect("monotonic clock is old enough");
        cache
            .0
            .lock()
            .unwrap()
            .insert(u1, (Stamp::default(), old, Arc::new(Vec::new())));
        cache
            .get_or_build(u2, Stamp::default(), || Ok(Vec::new()))
            .unwrap();
        let m = cache.0.lock().unwrap();
        assert!(!m.contains_key(&u1) && m.contains_key(&u2));
    }

    #[test]
    fn pool_is_built_once_per_stamp_and_user() {
        let cache = PoolCache::default();
        let (u1, u2) = (Id::from_bytes([1; 16]), Id::from_bytes([2; 16]));
        let built = Cell::new(0);
        let build = || {
            built.set(built.get() + 1);
            Ok(vec![cand(1)])
        };
        let a = cache.get_or_build(u1, (1, 1, 1), build).unwrap();
        let b = cache.get_or_build(u1, (1, 1, 1), build).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(built.get(), 1);
        // A moved stamp (new track, user data) builds again; another person has their own.
        cache.get_or_build(u1, (1, 2, 1), build).unwrap();
        cache.get_or_build(u1, (1, 2, 2), build).unwrap();
        cache.get_or_build(u2, (1, 2, 2), build).unwrap();
        assert_eq!(built.get(), 4);
        // A failed build is not kept.
        let bad = cache.get_or_build(u1, (9, 9, 9), || Err(engine_domain::EngineError::NotFound));
        assert!(bad.is_err());
        cache.get_or_build(u1, (9, 9, 9), build).unwrap();
        assert_eq!(built.get(), 5);
    }

    /// A repo whose rebuild always fails; counts the tries.
    #[derive(Default)]
    struct Failing(std::sync::atomic::AtomicUsize);

    impl MusicAffinityRepo for Failing {
        fn rebuild(&self, _now: i64) -> Result<AffinityCounts> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(engine_domain::EngineError::NotFound)
        }
        fn related_artists(&self, _artist: Id) -> Result<Vec<(Id, f32)>> {
            Ok(Vec::new())
        }
        fn colisten(&self, _track: Id) -> Result<Vec<(Id, f32)>> {
            Ok(Vec::new())
        }
        fn recent_tracks(&self, _user: Id, _limit: u32) -> Result<Vec<Id>> {
            Ok(Vec::new())
        }
        fn early_skips(&self, _user: Id, _now: i64) -> Result<Vec<Id>> {
            Ok(Vec::new())
        }
        fn pool_stamp(&self, _user: Id) -> Result<(i64, i64, i64)> {
            Ok((0, 0, 0))
        }
    }

    #[test]
    fn a_failing_rebuild_is_tried_once_a_day_not_on_every_ask() {
        let repo = Arc::new(Failing::default());
        let core = Core::new(
            crate::Repos::from_one(engine_testkit::FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
        .with_music_affinity(Arc::clone(&repo) as Arc<dyn MusicAffinityRepo>);
        assert!(core.music_affinity_stale());
        let seed = [Id::from_bytes([3; 16])];
        for _ in 0..3 {
            assert!(core.music_related_artists(&seed).is_empty());
            assert!(core.music_colisten(&seed).is_empty());
        }
        assert_eq!(repo.0.load(Ordering::SeqCst), 1);
        // The night job does not retry every pass either.
        assert!(!core.music_affinity_stale());
    }
}
