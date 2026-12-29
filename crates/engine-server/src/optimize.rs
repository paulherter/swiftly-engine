//! Optimized versions (OPT-1): a pre-made fMP4 HLS ladder (1080p ~8 Mbit, 720p ~2 Mbit, fixed 2 s
//! GOP) per file, made by the `optimize` job of the media worker. The job follows the [`Gate`]
//! like every heavy job: night window only, a full stop (SIGSTOP of the running ffmpeg) while
//! anyone plays. "Run now" in the admin page opens the window for three hours; playback still
//! wins. Settings (`optimize.*`) are read on every turn, so changes apply live.
//!
//! Which files: the policy ([`rank`]) is pure. Candidates are what people are likely to watch
//! soon: continue watching, new episodes of followed (favourite) shows, the watchlist
//! (favourite movies). People marked "slow line" come first; with nobody marked every person counts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use engine_core::Core;
use engine_core::optimized::{Stored, cap_bytes, plan_eviction, version_dir};
use engine_core::settings::Key;
use engine_db::Store;
use engine_domain::{
    EngineError, FileRepo, FileRow, Id, ItemKind, ItemQuery, ItemRepo, JobKind, JobRepo, JobSpec,
    OptimizedRepo, OptimizedState, OptimizedVersion, UserRepo,
};
use engine_ffmpeg::Hw;
use engine_ffmpeg::ladder::{self, LadderSpec};

use crate::config::Config;

/// A ladder may take this long per level (software encode of a long film at night).
const LEVEL_LIMIT: Duration = Duration::from_secs(8 * 3600);
/// The cache disk keeps at least this much free after a ladder.
const MIN_FREE_AFTER: u64 = 2 << 30;
/// The most candidates one pass queues.
const PASS_MAX: usize = 25;

/// Why a file is a candidate; the bigger, the sooner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    Watchlist = 1,
    NewEpisode = 2,
    ContinueWatching = 3,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub file: Id,
    pub item: Id,
    pub why: Why,
    /// The person who wants it is marked "slow line" (or was seen remote under 10 Mbit).
    pub slow: bool,
    pub added_at: i64,
    pub src_height: u32,
    pub duration_ms: i64,
    /// HDR or Dolby Vision: the copy is made through the tone map (WP-U2), or not at all when
    /// the machine has none.
    pub hdr: bool,
    /// Dolby Vision profile 5: the engine refuses it everywhere, so no copy either.
    pub dv5: bool,
    /// 8-bit H.264: the original file can serve as the top rung of the master (WP-U3).
    pub h264_8bit: bool,
}

impl Candidate {
    pub fn score(&self) -> u32 {
        self.why as u32 * 10 + if self.slow { 25 } else { 0 }
    }
}

fn is_hdr(s: &engine_domain::StreamRow) -> bool {
    s.dv_profile.is_some()
        || s.video_range
            .as_deref()
            .is_some_and(|r| !r.eq_ignore_ascii_case("sdr"))
}

fn is_h264_8bit(s: &engine_domain::StreamRow) -> bool {
    s.codec.as_deref() == Some("h264") && s.bit_depth.unwrap_or(8) <= 8
}

/// A stored version made with an older ladder recipe: made again (its files stay playable until
/// the new ones replace them).
fn version_outdated(v: &OptimizedVersion) -> bool {
    v.ladder_rev < ladder::LADDER_REV
}

/// HDR sources get a copy only through a tone map and only while the server may convert video:
/// with the switch off the night copies stay as before the tone map (SDR only), because the
/// heavy 4K/HDR encode is not decided yet.
pub fn hdr_copies_allowed(has_tone_map: bool, transcoding_on: bool) -> bool {
    has_tone_map && transcoding_on
}

/// The files to make, best first: one entry per file (the strongest reason wins, a slow-line
/// person anywhere makes it slow), without what is done, too small, Dolby Vision profile 5, or
/// HDR when the machine has no tone map (`tone_ok` false).
pub fn rank(cands: Vec<Candidate>, done: &HashSet<Id>, hw: Hw, tone_ok: bool) -> Vec<Candidate> {
    let mut by_file: HashMap<Id, Candidate> = HashMap::new();
    for c in cands {
        if done.contains(&c.file)
            || c.dv5
            || (c.hdr && !tone_ok)
            || ladder::levels_for(c.src_height, false, hw, c.h264_8bit).is_empty()
        {
            continue;
        }
        by_file
            .entry(c.file)
            .and_modify(|e| {
                e.why = e.why.max(c.why);
                e.slow |= c.slow;
                e.added_at = e.added_at.max(c.added_at);
            })
            .or_insert(c);
    }
    let mut v: Vec<Candidate> = by_file.into_values().collect();
    v.sort_by(|a, b| {
        b.score()
            .cmp(&a.score())
            .then(b.added_at.cmp(&a.added_at))
            .then(a.file.cmp(&b.file))
    });
    v
}

pub struct Optimizer {
    core: Core,
    store: Store,
    ffmpeg: PathBuf,
    cache: PathBuf,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

impl Optimizer {
    pub fn new(core: Core, store: Store, cfg: &Config) -> Self {
        Optimizer {
            core,
            store,
            ffmpeg: cfg.ffmpeg.clone(),
            cache: cfg.cache_dir.clone(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.core.optimize_on()
    }

    /// The admin pressed "run now" less than three hours ago.
    pub fn run_now_active(&self) -> bool {
        self.core
            .settings()
            .get_string(Key::OptimizeRunNowAt)
            .ok()
            .and_then(|t| t.parse::<i64>().ok())
            .is_some_and(|t| now_ms() < t + engine_core::optimized::RUN_NOW_MS)
    }

    fn cap_now(&self, used: u64) -> u64 {
        let pct = self
            .core
            .settings()
            .get_u32(Key::OptimizeCapPercent)
            .unwrap_or(engine_core::optimized::DEFAULT_CAP_PERCENT);
        let free = engine_ffmpeg::proc::free_bytes(&self.cache).unwrap_or(0);
        cap_bytes(pct, free, used)
    }

    /// Offline audio copies (MU-7) live under the same cap; they are evicted by their own route.
    fn audio_copies_bytes(&self) -> u64 {
        engine_core::audio_copy::used_bytes(&self.cache)
    }

    fn stored(&self) -> Vec<OptimizedVersion> {
        OptimizedRepo::list(&self.store).unwrap_or_default()
    }

    /// Queues the best candidates that are not done. Called by the worker inside the window.
    pub fn enqueue_pass(&self) {
        if !self.enabled() {
            return;
        }
        let all = self.stored();
        let done: HashSet<Id> = all
            .iter()
            .filter(|v| v.state == OptimizedState::Ready || v.state == OptimizedState::Failed)
            .filter(|v| !version_outdated(v))
            .map(|v| v.file_id)
            .collect();
        let used: u64 = all.iter().map(|v| v.bytes).sum::<u64>() + self.audio_copies_bytes();
        let cap = self.cap_now(used);
        let mut n = 0;
        let hw = self.core.hw_info().map_or(Hw::None, |i| i.hw());
        let tone_ok = hdr_copies_allowed(
            self.core.optimize_tonemap().is_some(),
            self.core.transcoding_enabled(),
        );
        for c in rank(self.collect(), &done, hw, tone_ok)
            .into_iter()
            .take(PASS_MAX)
        {
            // A ladder that can never fit the cap is not queued (it would only fail every night).
            let est = ladder::estimate_bytes(
                &ladder::levels_for(c.src_height, false, hw, c.h264_8bit),
                c.duration_ms as f64 / 1000.0,
            );
            if est > cap {
                continue;
            }
            let mut spec = JobSpec::new(JobKind::Optimize, c.file.to_string());
            spec.priority = u8::try_from(c.score().min(255)).unwrap_or(255);
            if JobRepo::enqueue(&self.store, spec, now_ms()).is_ok() {
                n += 1;
            }
        }
        if n > 0 {
            tracing::info!(files = n, "optimized versions queued");
        }
    }

    /// The candidates of every person that counts (see the module text).
    fn collect(&self) -> Vec<Candidate> {
        let users = UserRepo::list(&self.store).unwrap_or_default();
        let marked = self.core.slow_users();
        let mut out = Vec::new();
        for u in users.iter().filter(|u| !u.policy.is_disabled) {
            let slow = marked.contains(&u.id) || self.core.seen_slow(u.id);
            if !marked.is_empty() && !slow {
                continue;
            }
            let q = |kinds: Vec<ItemKind>, fav: Option<bool>, resume: Option<bool>| ItemQuery {
                kinds,
                recursive: true,
                is_favorite: fav,
                is_resumable: resume,
                user: Some(u.id),
                limit: 50,
                ..ItemQuery::default()
            };
            let run = |q: ItemQuery| {
                ItemRepo::query(&self.store, &q)
                    .map(|p| p.items)
                    .unwrap_or_default()
            };
            for row in run(q(
                vec![ItemKind::Movie, ItemKind::Episode],
                None,
                Some(true),
            )) {
                self.push(
                    &mut out,
                    &row.files,
                    row.id,
                    row.added_at,
                    Why::ContinueWatching,
                    slow,
                );
            }
            for row in run(q(vec![ItemKind::Movie], Some(true), None)) {
                self.push(
                    &mut out,
                    &row.files,
                    row.id,
                    row.added_at,
                    Why::Watchlist,
                    slow,
                );
            }
            for show in run(q(vec![ItemKind::Series], Some(true), None)) {
                let eq = ItemQuery {
                    parent: Some(show.id),
                    kinds: vec![ItemKind::Episode],
                    recursive: true,
                    is_played: Some(false),
                    user: Some(u.id),
                    limit: 20,
                    ..ItemQuery::default()
                };
                let mut eps = run(eq);
                eps.sort_by_key(|e| std::cmp::Reverse(e.added_at));
                for e in eps.into_iter().take(3) {
                    self.push(&mut out, &e.files, e.id, e.added_at, Why::NewEpisode, slow);
                }
            }
        }
        out
    }

    fn push(
        &self,
        out: &mut Vec<Candidate>,
        files: &[FileRow],
        item: Id,
        added: i64,
        why: Why,
        slow: bool,
    ) {
        let Some(f) = files
            .iter()
            .find(|f| f.kind == engine_domain::FileKind::Video && f.missing_since.is_none())
        else {
            return;
        };
        let Ok(Some(info)) = FileRepo::media_info(&self.store, f.id) else {
            return;
        };
        let v = info
            .streams
            .iter()
            .find(|s| s.kind == Some(engine_domain::StreamKind::Video));
        out.push(Candidate {
            file: f.id,
            item,
            why,
            slow,
            added_at: added,
            src_height: v.and_then(|s| s.height).unwrap_or(0),
            duration_ms: info.duration_ms.unwrap_or(7_200_000),
            hdr: v.is_some_and(is_hdr),
            dv5: v.is_some_and(|s| s.dv_profile == Some(5)),
            h264_8bit: v.is_some_and(is_h264_8bit),
        });
    }

    /// Removes one version (row and files).
    fn drop_version(&self, file: Id) {
        let dir = version_dir(&self.cache, file);
        if dir.starts_with(self.cache.join("optimized")) && dir != self.cache.join("optimized") {
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = OptimizedRepo::delete(&self.store, file);
    }

    /// Makes the ladder of one file. `cancel` stops it, `pause` freezes the ffmpeg.
    pub fn job(
        &self,
        f: &FileRow,
        path: &Path,
        cancel: &AtomicBool,
        pause: &AtomicBool,
        low_io: bool,
    ) -> Result<(), EngineError> {
        if !self.enabled() {
            return Ok(());
        }
        let existing = OptimizedRepo::get(&self.store, f.id)?;
        if existing.as_ref().is_some_and(|v| {
            v.src_size == f.size
                && v.src_mtime_ns == f.mtime_ns
                && v.state == OptimizedState::Ready
                && !version_outdated(v)
        }) {
            return Ok(());
        }
        let info = FileRepo::media_info(&self.store, f.id)?.ok_or(EngineError::NotFound)?;
        let vs = info
            .streams
            .iter()
            .find(|s| s.kind == Some(engine_domain::StreamKind::Video))
            .ok_or(EngineError::NotFound)?;
        let (w, h) = (vs.width.unwrap_or(0), vs.height.unwrap_or(0));
        // One read of the hardware choice (a second lock in the same statement would deadlock).
        let hwi = self.core.hw_info();
        let hw_kind = hwi.as_ref().map_or(Hw::None, |i| i.hw());
        let levels = ladder::levels_for(h, false, hw_kind, is_h264_8bit(vs));
        if levels.is_empty() {
            return Ok(());
        }
        // HDR: the copy is SDR through the tone map; none on this machine (or Dolby Vision
        // profile 5) means no copy rather than a grey picture.
        let tonemap = if is_hdr(vs) {
            let t = self.core.optimize_tonemap();
            if !hdr_copies_allowed(t.is_some(), self.core.transcoding_enabled())
                || vs.dv_profile == Some(5)
            {
                tracing::info!(file = %f.id, "optimized version skipped: HDR source without a tone map");
                return Ok(());
            }
            t
        } else {
            None
        };
        let secs = info.duration_ms.unwrap_or(7_200_000) as f64 / 1000.0;
        let est = ladder::estimate_bytes(&levels, secs);
        let all = self.stored();
        let others: Vec<Stored> = all
            .iter()
            .filter(|v| v.file_id != f.id)
            .map(|v| Stored {
                file: v.file_id,
                bytes: v.bytes,
                last_used_at: v.last_used_at,
            })
            .collect();
        let used: u64 = others.iter().map(|s| s.bytes).sum::<u64>() + self.audio_copies_bytes();
        let Some(evict) = plan_eviction(&others, self.cap_now(used), est) else {
            tracing::info!(file = %f.id, need = est, "optimized version does not fit the storage cap, skipped");
            return Ok(());
        };
        for id in &evict {
            tracing::info!(file = %id, "storage cap: removing the oldest optimized version");
            self.drop_version(*id);
        }
        if engine_ffmpeg::proc::free_bytes(&self.cache)
            .is_some_and(|free| free < est + MIN_FREE_AFTER)
        {
            return Err(EngineError::DiskFull);
        }
        let final_dir = version_dir(&self.cache, f.id);
        let tmp = final_dir.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).map_err(|e| EngineError::Io(e.to_string()))?;
        let (hw, device, decode) = match &hwi {
            Some(i) => (
                i.hw(),
                i.device.clone().unwrap_or_default(),
                vs.codec
                    .as_deref()
                    .is_some_and(|c| i.can_hw_decode(c, vs.bit_depth.is_some_and(|b| b > 8))),
            ),
            None => (engine_ffmpeg::Hw::None, PathBuf::new(), false),
        };
        let spec = LadderSpec {
            input: path.to_path_buf(),
            out_dir: tmp.clone(),
            levels: levels.clone(),
            src_width: w,
            src_height: h,
            audio_pos: 0,
            hw,
            hw_device: device,
            hw_decode: decode,
            tonemap,
        };
        let started = std::time::Instant::now();
        let out =
            ladder::run(&self.ffmpeg, &spec, low_io, LEVEL_LIMIT, cancel, pause).map_err(|e| {
                let _ = std::fs::remove_dir_all(&tmp);
                EngineError::Io(e)
            })?;
        let _ = std::fs::remove_dir_all(&final_dir);
        std::fs::rename(&tmp, &final_dir).map_err(|e| EngineError::Io(e.to_string()))?;
        let now = now_ms();
        OptimizedRepo::put(
            &self.store,
            OptimizedVersion {
                file_id: f.id,
                item_id: f.item_id.unwrap_or(f.id),
                state: OptimizedState::Ready,
                levels: levels.iter().map(|l| l.height).collect(),
                bytes: out.bytes,
                src_size: f.size,
                src_mtime_ns: f.mtime_ns,
                ladder_rev: ladder::LADDER_REV,
                created_at: now,
                last_used_at: now,
                error: None,
            },
        )?;
        tracing::info!(
            file = %f.id, bytes = out.bytes, secs = started.elapsed().as_secs(),
            hw = hw_name(hw), software_fallback = out.software_fallback, "optimized version ready"
        );
        Ok(())
    }
}

fn hw_name(h: engine_ffmpeg::Hw) -> &'static str {
    match h {
        engine_ffmpeg::Hw::None => "software",
        engine_ffmpeg::Hw::Qsv => "qsv",
        engine_ffmpeg::Hw::Vaapi => "vaapi",
        engine_ffmpeg::Hw::Nvenc => "nvenc",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    fn cand(n: u8, why: Why, slow: bool, added: i64, h: u32) -> Candidate {
        Candidate {
            file: id(n),
            item: id(n + 100),
            why,
            slow,
            added_at: added,
            src_height: h,
            duration_ms: 3_600_000,
            hdr: false,
            dv5: false,
            h264_8bit: true,
        }
    }

    #[test]
    fn continue_watching_beats_new_episodes_beats_the_watchlist() {
        let v = rank(
            vec![
                cand(1, Why::Watchlist, false, 9, 1080),
                cand(2, Why::NewEpisode, false, 1, 1080),
                cand(3, Why::ContinueWatching, false, 1, 1080),
            ],
            &HashSet::new(),
            Hw::Qsv,
            true,
        );
        let order: Vec<Id> = v.iter().map(|c| c.file).collect();
        assert_eq!(order, [id(3), id(2), id(1)]);
    }

    #[test]
    fn a_slow_line_person_comes_first_and_one_file_appears_once() {
        let v = rank(
            vec![
                cand(1, Why::ContinueWatching, false, 5, 1080),
                cand(2, Why::Watchlist, true, 1, 1080),
                cand(2, Why::NewEpisode, false, 7, 1080),
            ],
            &HashSet::new(),
            Hw::Qsv,
            true,
        );
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].file, id(2), "slow line wins: 2*10+25 > 3*10");
        assert_eq!(v[0].why, Why::NewEpisode, "the stronger reason is kept");
        assert!(v[0].slow);
        assert_eq!(v[0].added_at, 7);
    }

    #[test]
    fn versions_of_an_older_recipe_are_outdated() {
        let mut v = OptimizedVersion {
            file_id: id(1),
            item_id: id(1),
            state: OptimizedState::Ready,
            levels: vec![1080, 720],
            bytes: 1,
            src_size: 1,
            src_mtime_ns: 1,
            ladder_rev: 0,
            created_at: 1,
            last_used_at: 1,
            error: None,
        };
        assert!(version_outdated(&v));
        v.ladder_rev = ladder::LADDER_REV;
        assert!(!version_outdated(&v));
    }

    #[test]
    fn done_small_and_hdr_files_are_left_out() {
        let mut hdr = cand(3, Why::ContinueWatching, false, 1, 2160);
        hdr.hdr = true;
        let done: HashSet<Id> = [id(1)].into();
        let v = rank(
            vec![
                cand(1, Why::ContinueWatching, false, 1, 1080),
                cand(2, Why::ContinueWatching, false, 1, 576),
                hdr,
                cand(4, Why::Watchlist, false, 1, 720),
            ],
            &done,
            Hw::Qsv,
            false,
        );
        assert_eq!(v.iter().map(|c| c.file).collect::<Vec<_>>(), [id(4)]);
    }

    #[test]
    fn hdr_copies_need_a_tone_map_and_the_switch_on() {
        assert!(hdr_copies_allowed(true, true));
        assert!(
            !hdr_copies_allowed(true, false),
            "switch off: SDR copies only"
        );
        assert!(!hdr_copies_allowed(false, true));
    }

    #[test]
    fn hdr_files_are_made_when_a_tone_map_exists_except_dolby_vision_5() {
        let mut hdr = cand(1, Why::ContinueWatching, false, 1, 2160);
        hdr.hdr = true;
        let mut dv5 = cand(2, Why::ContinueWatching, false, 1, 2160);
        dv5.hdr = true;
        dv5.dv5 = true;
        let v = rank(
            vec![hdr.clone(), dv5.clone()],
            &HashSet::new(),
            Hw::Qsv,
            true,
        );
        assert_eq!(v.iter().map(|c| c.file).collect::<Vec<_>>(), [id(1)]);
        let v = rank(vec![hdr, dv5], &HashSet::new(), Hw::Qsv, false);
        assert!(v.is_empty(), "no tone map: HDR stays out");
    }

    #[test]
    fn a_software_machine_still_ranks_a_1080p_h264_file_for_its_720p_rung() {
        let v = rank(
            vec![cand(1, Why::Watchlist, false, 1, 1080)],
            &HashSet::new(),
            Hw::None,
            false,
        );
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn equal_scores_take_the_newest_first() {
        let v = rank(
            vec![
                cand(1, Why::Watchlist, false, 1, 1080),
                cand(2, Why::Watchlist, false, 3, 1080),
                cand(3, Why::Watchlist, false, 2, 1080),
            ],
            &HashSet::new(),
            Hw::Qsv,
            true,
        );
        assert_eq!(
            v.iter().map(|c| c.file).collect::<Vec<_>>(),
            [id(2), id(3), id(1)]
        );
    }
}
