//! Keyframe index from `ffprobe` packets, cached per file (size + mtime), and the HLS playlist
//! built from it with ffmpeg's own cut rule (03 2.5): the next keyframe at or after
//! `previous boundary + target`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use engine_domain::EngineError;
use serde::{Deserialize, Serialize};

use crate::SEGMENT_SECS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyframeIndex {
    pub keyframes: Vec<f64>,
    pub duration: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub dur: f64,
}

/// `Copy`: cuts at source keyframes. `Uniform`: encodes force a keyframe every target seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentPlan {
    pub segments: Vec<Segment>,
}

/// Segment length for a player that says where it begins, in seconds, and the longest film it is for.
const SHORT_SEGMENT_SECS: u32 = 3;
const SHORT_UP_TO_SECS: f64 = 4.0 * 3600.0;

/// Shortest last segment of a uniform plan, in seconds.
const MIN_TAIL: f64 = 0.25;

impl SegmentPlan {
    /// Boundaries by ffmpeg's rule from a keyframe list. No keyframes: uniform segments.
    pub fn from_keyframes(idx: &KeyframeIndex, target: f64) -> Self {
        Self::cut(idx, target, None)
    }

    /// Shorter segments for a player that begins at `at`, and one of them begins at the last keyframe
    /// before it: a player shows nothing before it has a whole segment, and what lies before the
    /// place is loaded for nothing. A very long film keeps the usual length, because every cut stands
    /// in ffmpeg's command line.
    pub fn for_start(idx: &KeyframeIndex, at: f64) -> Self {
        let long = idx.duration > SHORT_UP_TO_SECS;
        let target = if long {
            SEGMENT_SECS
        } else {
            SHORT_SEGMENT_SECS
        };
        Self::cut(idx, f64::from(target), Some(at))
    }

    fn cut(idx: &KeyframeIndex, target: f64, at: Option<f64>) -> Self {
        if idx.keyframes.is_empty() {
            return Self::uniform(idx.duration, target);
        }
        let mut starts = vec![0.0_f64];
        let mut last = idx.keyframes[0].max(0.0);
        let begin = at.and_then(|at| idx.keyframes.iter().rev().find(|k| **k <= at).copied());
        for &k in &idx.keyframes[1..] {
            if k - last >= target || (begin == Some(k) && k > last) {
                starts.push(k);
                last = k;
            }
        }
        Self::from_starts(&starts, idx.duration)
    }

    /// The number of the segment that holds the second `at`.
    pub fn index_at(&self, at: f64) -> u32 {
        let after = self.segments.partition_point(|s| s.start <= at);
        u32::try_from(after.saturating_sub(1)).unwrap_or(0)
    }

    pub fn uniform(duration: f64, target: f64) -> Self {
        Self::uniform_with_tail(duration, target, MIN_TAIL)
    }

    /// [`Self::uniform`], where a remainder under `min_tail` belongs to the last segment.
    pub fn uniform_with_tail(duration: f64, target: f64, min_tail: f64) -> Self {
        // A remainder this small (a container a few ms longer than its last frame) is no
        // segment: ffmpeg never writes a file for it, so a player asking for it would wait for
        // a segment that cannot exist.
        let full = (duration / target).floor().max(0.0);
        let tail = duration - full * target;
        let n = if full >= 1.0 && tail < min_tail {
            full as usize
        } else {
            (full as usize + 1).max(1)
        };
        let starts: Vec<f64> = (0..n).map(|i| i as f64 * target).collect();
        Self::from_starts(&starts, duration)
    }

    fn from_starts(starts: &[f64], duration: f64) -> Self {
        let segments = starts
            .iter()
            .enumerate()
            .map(|(i, &st)| {
                let end = starts.get(i + 1).copied().unwrap_or(duration.max(st));
                Segment {
                    start: st,
                    dur: (end - st).max(0.0),
                }
            })
            .collect();
        SegmentPlan { segments }
    }

    pub fn len(&self) -> usize {
        self.segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }
}

/// The VOD playlist. `suffix` (already validated, e.g. `?PlaySessionId=...`) is appended to
/// every child URL.
pub fn playlist(plan: &SegmentPlan, prefix: &str, suffix: &str) -> String {
    let target = plan
        .segments
        .iter()
        .map(|s| s.dur.ceil() as u32)
        .max()
        .unwrap_or(SEGMENT_SECS)
        .max(1);
    let mut o = String::from("#EXTM3U\n#EXT-X-VERSION:7\n");
    o.push_str(&format!("#EXT-X-TARGETDURATION:{target}\n"));
    o.push_str("#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    o.push_str(&format!("#EXT-X-MAP:URI=\"{prefix}-1.mp4{suffix}\"\n"));
    for (i, s) in plan.segments.iter().enumerate() {
        o.push_str(&format!("#EXTINF:{:.6},\n{prefix}{i}.mp4{suffix}\n", s.dur));
    }
    o.push_str("#EXT-X-ENDLIST\n");
    o
}

/// Parses `ffprobe -of csv` output of [`crate::build_probe_argv`].
pub fn parse_probe(out: &str) -> KeyframeIndex {
    let mut kf = Vec::new();
    let mut duration = 0.0;
    for line in out.lines() {
        let f: Vec<&str> = line.trim().split(',').collect();
        match f.as_slice() {
            ["packet", pts, flags, ..] if flags.contains('K') => {
                if let Ok(t) = pts.parse::<f64>() {
                    kf.push(t);
                }
            }
            ["format", d, ..] => duration = d.parse().unwrap_or(0.0),
            _ => {}
        }
    }
    kf.sort_by(f64::total_cmp);
    kf.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    KeyframeIndex {
        keyframes: kf,
        duration,
    }
}

fn cache_name(file: &Path, size: u64, mtime_ns: i64) -> String {
    let mut h = blake3::Hasher::new();
    h.update(file.as_os_str().as_encoded_bytes());
    h.update(&size.to_le_bytes());
    h.update(&mtime_ns.to_le_bytes());
    format!("{}.json", &h.finalize().to_hex()[..32])
}

/// Keyframe index from the cache only (no probing).
pub fn cached_index(file: &Path, size: u64, mtime_ns: i64, cache: &Path) -> Option<KeyframeIndex> {
    let entry = cache
        .join("keyframes")
        .join(cache_name(file, size, mtime_ns));
    let b = std::fs::read(entry).ok()?;
    serde_json::from_slice::<KeyframeIndex>(&b).ok()
}

/// One build that runs now. A background build (the night job) yields to a play start of the
/// same file: the play start sets `yield_now`, the scan stops, and the play start scans itself.
struct Build {
    background: bool,
    yield_now: AtomicBool,
}

type InflightMap = HashMap<String, Arc<Build>>;

/// Builds that run now, by cache name: a second caller (a request, the background job, `prepare`)
/// waits for the running one instead of scanning the same file twice.
fn inflight() -> &'static Mutex<InflightMap> {
    static S: OnceLock<Mutex<InflightMap>> = OnceLock::new();
    S.get_or_init(Mutex::default)
}

fn lock_map(m: &Mutex<InflightMap>) -> std::sync::MutexGuard<'_, InflightMap> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Inflight(String);

impl Drop for Inflight {
    fn drop(&mut self) {
        lock_map(inflight()).remove(&self.0);
    }
}

/// True while a build of this file's index runs.
pub fn index_building(file: &Path, size: u64, mtime_ns: i64) -> bool {
    lock_map(inflight()).contains_key(&cache_name(file, size, mtime_ns))
}

/// Registers this caller's build, or returns the one that runs. A play start (a caller with a
/// wait deadline) that meets a background build tells it to yield.
fn claim_build(name: &str, ctl: &ScanCtl<'_>) -> Result<Arc<Build>, Arc<Build>> {
    let mut map = lock_map(inflight());
    if let Some(running) = map.get(name) {
        if running.background && ctl.wait_until.is_some() && !ctl.background {
            running.yield_now.store(true, Ordering::SeqCst);
        }
        return Err(Arc::clone(running));
    }
    let b = Arc::new(Build {
        background: ctl.background,
        yield_now: AtomicBool::new(false),
    });
    map.insert(name.to_owned(), Arc::clone(&b));
    Ok(b)
}

/// Keyframe index of `file`, from `<cache>/keyframes/` when size and mtime match, else probed.
pub fn keyframe_index(
    ffprobe: &Path,
    file: &Path,
    size: u64,
    mtime_ns: i64,
    cache: &Path,
) -> Result<KeyframeIndex, EngineError> {
    keyframe_index_ctl(ffprobe, file, size, mtime_ns, cache, None, None)
}

/// [`keyframe_index`] for background callers: the scan is killed when `stop` is set and paused
/// (SIGSTOP) while `pause` is set (somebody plays).
pub fn keyframe_index_ctl(
    ffprobe: &Path,
    file: &Path,
    size: u64,
    mtime_ns: i64,
    cache: &Path,
    stop: Option<&std::sync::atomic::AtomicBool>,
    pause: Option<&std::sync::atomic::AtomicBool>,
) -> Result<KeyframeIndex, EngineError> {
    keyframe_index_with(
        ffprobe,
        file,
        size,
        mtime_ns,
        cache,
        ScanCtl {
            stop,
            pause,
            background: true,
            ..ScanCtl::default()
        },
    )
}

/// Controls of one index scan.
#[derive(Default, Clone, Copy)]
pub struct ScanCtl<'a> {
    pub stop: Option<&'a std::sync::atomic::AtomicBool>,
    pub pause: Option<&'a std::sync::atomic::AtomicBool>,
    /// Called with `true` once the paused scan is stopped (it can give back what it holds) and
    /// with `false` before it continues (it takes that back; may block).
    pub on_pause: Option<&'a (dyn Fn(bool) + Sync)>,
    /// How long to wait for another scan of the same file (then `Busy`); `None` waits as long as
    /// it runs. A caller with a deadline is a play start.
    pub wait_until: Option<std::time::Instant>,
    /// Background work (the night job): a play start of the same file makes this scan stop with
    /// `Busy` and scans itself, so nobody waits on a scan that is paused or slow.
    pub background: bool,
}

/// [`keyframe_index_ctl`] with all controls.
pub fn keyframe_index_with(
    ffprobe: &Path,
    file: &Path,
    size: u64,
    mtime_ns: i64,
    cache: &Path,
    ctl: ScanCtl<'_>,
) -> Result<KeyframeIndex, EngineError> {
    let stop = ctl.stop;
    let dir = cache.join("keyframes");
    let name = cache_name(file, size, mtime_ns);
    let entry = dir.join(&name);
    let build = loop {
        if let Some(i) = cached_index(file, size, mtime_ns, cache) {
            return Ok(i);
        }
        if let Ok(b) = claim_build(&name, &ctl) {
            break b;
        }
        // Somebody else scans this file: wait for the result instead of reading it twice (a
        // background scan was just told to yield and goes away in a moment).
        if stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
            return Err(EngineError::Io("keyframe scan stopped".into()));
        }
        if ctl
            .wait_until
            .is_some_and(|d| std::time::Instant::now() >= d)
        {
            // Only the waiting phase gives this: the caller maps it to its own Busy answer.
            return Err(EngineError::Busy {
                retry_after: Duration::ZERO,
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let _guard = Inflight(name.clone());
    if let Some(i) = cached_index(file, size, mtime_ns, cache) {
        return Ok(i);
    }
    // Matroska with usable cues: the index comes from header + cues (a few MB), no packet scan.
    let idx = match crate::mkv_cues::index_from_cues(file) {
        Some(i) => i,
        None => match scan(ffprobe, file, ctl, &build.yield_now) {
            Ok(i) => i,
            Err(_) if build.yield_now.load(Ordering::SeqCst) => {
                tracing::info!(file = %file.display(), "background keyframe scan yielded to a play start");
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(60),
                });
            }
            Err(e) => return Err(e),
        },
    };
    if std::fs::create_dir_all(&dir).is_ok() {
        let tmp: PathBuf = dir.join(format!("{name}.tmp"));
        if let Ok(b) = serde_json::to_vec(&idx)
            && std::fs::write(&tmp, b).is_ok()
        {
            let _ = std::fs::rename(&tmp, &entry);
        }
    }
    Ok(idx)
}

/// A listing that ends this long before the end of the picture is read a second time.
const EARLY_END_SECS: f64 = 60.0;

/// Where the last video packet of a [`crate::build_probe_argv`] listing stands, in seconds, when
/// that is too early for a file of this `duration`. The picture may be shorter than the file; most
/// containers say so. Packets without times say nothing.
fn early_end(out: &str, duration: f64) -> Option<f64> {
    let first = |kind: &'static str| {
        out.lines()
            .filter_map(move |l| l.trim().strip_prefix(kind)?.split(',').next())
    };
    let end = first("packet,")
        .filter_map(|pts| pts.parse::<f64>().ok())
        .reduce(f64::max);
    if end.is_none() && first("packet,").next().is_some() {
        return None;
    }
    let end = end.unwrap_or(0.0);
    let picture = first("stream,")
        .find_map(|d| d.parse::<f64>().ok())
        .filter(|d| *d > 0.0)
        .map_or(duration, |d| d.min(duration));
    (picture - end > EARLY_END_SECS).then_some(end)
}

/// The full packet scan. ffprobe says nothing when reading breaks off in mid-file (exit 0, a short
/// list), and the index is kept for good. So a list that ends early must come out the same twice.
fn scan(
    ffprobe: &Path,
    file: &Path,
    ctl: ScanCtl<'_>,
    yield_now: &AtomicBool,
) -> Result<KeyframeIndex, EngineError> {
    let (idx, early) = scan_once(ffprobe, file, ctl, yield_now)?;
    let Some(end) = early else {
        return Ok(idx);
    };
    let (again, early) = scan_once(ffprobe, file, ctl, yield_now)?;
    if early.is_none_or(|e| (end - e).abs() < 1.0) {
        return Ok(again);
    }
    Err(EngineError::Io("keyframe scan broke off".into()))
}

/// One `ffprobe` packet scan (reads the whole file) and its [`early_end`].
fn scan_once(
    ffprobe: &Path,
    file: &Path,
    ctl: ScanCtl<'_>,
    yield_now: &AtomicBool,
) -> Result<(KeyframeIndex, Option<f64>), EngineError> {
    let mut cmd = Command::new(ffprobe);
    crate::proc::clean_env(&mut cmd);
    cmd.args(crate::argv::build_probe_argv(file));
    let out = run_capped_yielding(
        &mut cmd,
        Duration::from_secs(900),
        64 << 20,
        ctl.stop,
        Some(yield_now),
        ctl.pause,
        ctl.on_pause,
    )
    .output()
    .ok_or_else(|| EngineError::Io("ffprobe keyframe scan failed".into()))?;
    let out = String::from_utf8_lossy(&out);
    let idx = parse_probe(&out);
    if idx.duration <= 0.0 {
        return Err(EngineError::Io("ffprobe returned no duration".into()));
    }
    let early = early_end(&out, idx.duration);
    Ok((idx, early))
}

/// Container duration in seconds from the header (fast, no packet scan).
pub fn quick_duration(ffprobe: &Path, file: &Path) -> Option<f64> {
    let mut cmd = Command::new(ffprobe);
    crate::proc::clean_env(&mut cmd);
    cmd.args(crate::argv::build_duration_argv(file));
    let out = run_capped(&mut cmd, Duration::from_secs(20), 4096)?;
    let text = String::from_utf8_lossy(&out);
    text.lines()
        .find_map(|l| l.trim().rsplit(',').next()?.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
}

/// Whether the container itself says where its keyframes stand (Matroska, MP4), so that a seek
/// lands on one at or before the wanted time and never behind it.
pub fn seeks_by_index(file: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 8];
    std::fs::File::open(file).is_ok_and(|mut f| f.read_exact(&mut b).is_ok())
        && (b[..4] == [0x1A, 0x45, 0xDF, 0xA3] || &b[4..] == b"ftyp")
}

/// How far another keyframe has to stand behind the wanted one, beyond what the seek adds, that it
/// can not be taken for it (pictures are stored a little before they are shown).
const NEXT_KEYFRAME_CLEAR: f64 = 0.5;

/// Whether a copy-mode seek to the keyframe at `start` needs no [`landing`] probe in a file that
/// [`seeks_by_index`]: the next keyframe is so far behind that the seek can not reach it. `ffmpeg`
/// counts the target from the start of the file, which is at most the first keyframe.
pub fn landing_is_known(keyframes: &[f64], start: f64) -> bool {
    let Some(first) = keyframes.first() else {
        return false;
    };
    let i = keyframes.partition_point(|k| *k < start - 0.002);
    let reach = start + crate::argv::SEEK_PAST_KEYFRAME + first.max(0.0) + NEXT_KEYFRAME_CLEAR;
    keyframes.get(i).is_some_and(|k| (k - start).abs() < 0.002)
        && keyframes.get(i + 1).is_none_or(|n| *n > reach)
}

/// Presentation time in seconds of the first video packet a copy-mode seek to `seek` yields.
pub fn landing(ffmpeg: &Path, cwd: &Path, input: &Path, seek: f64) -> Option<f64> {
    let mut cmd = Command::new(ffmpeg);
    crate::proc::clean_env(&mut cmd);
    cmd.current_dir(cwd);
    cmd.args(crate::argv::build_landing_argv(input, seek));
    let out = run_capped(&mut cmd, Duration::from_secs(20), 1 << 20)?;
    parse_landing(&String::from_utf8_lossy(&out))
}

/// Parses `framecrc` output: `#tb 0: n/d` and `0, dts, pts, duration, size, crc`.
pub fn parse_landing(out: &str) -> Option<f64> {
    let tb = out.lines().find_map(|l| l.strip_prefix("#tb 0:"))?.trim();
    let (n, d) = tb.split_once('/')?;
    let (n, d): (f64, f64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
    let line = out
        .lines()
        .find(|l| !l.starts_with('#') && !l.trim().is_empty())?;
    let pts: f64 = line.split(',').nth(2)?.trim().parse().ok()?;
    (d > 0.0).then_some(pts * n / d)
}

/// Runs a short-lived helper to completion with a wall-clock limit and an output cap.
pub fn run_capped(cmd: &mut Command, limit: Duration, cap: usize) -> Option<Vec<u8>> {
    run_capped_stop(cmd, limit, cap, None, None)
}

/// Like `run_capped`; the child group is also killed when `stop` is set (shutdown) and is
/// stopped (SIGSTOP) while `pause` is set; paused time does not count against `limit`.
pub fn run_capped_stop(
    cmd: &mut Command,
    limit: Duration,
    cap: usize,
    stop: Option<&std::sync::atomic::AtomicBool>,
    pause: Option<&std::sync::atomic::AtomicBool>,
) -> Option<Vec<u8>> {
    run_capped_hooked(cmd, limit, cap, stop, pause, None)
}

/// [`run_capped_stop`] with a pause hook (see [`ScanCtl::on_pause`]).
pub fn run_capped_hooked(
    cmd: &mut Command,
    limit: Duration,
    cap: usize,
    stop: Option<&std::sync::atomic::AtomicBool>,
    pause: Option<&std::sync::atomic::AtomicBool>,
    on_pause: Option<&(dyn Fn(bool) + Sync)>,
) -> Option<Vec<u8>> {
    run_capped_yielding(cmd, limit, cap, stop, None, pause, on_pause).output()
}

/// How a capped run ended.
pub(crate) enum Run {
    /// Exit status 0; its output.
    Done(Vec<u8>),
    /// It could not start, ended with an error or wrote more than the cap.
    Failed,
    /// It did not get to its end: over the limit, stopped, killed by a signal, or the disk went away.
    Cut,
}

/// Exit codes of an ffmpeg that did not get to its end: 255 after a stop signal, else the low byte
/// of the negative Linux error number when the disk or the share gave up.
const CUT_CODES: [i32; 10] = [
    255, // stop signal
    251, // EIO
    250, // ENXIO
    237, // ENODEV
    228, // ENOSPC
    149, // ENOTCONN
    146, // ETIMEDOUT
    144, // EHOSTDOWN
    140, // ESTALE
    134, // EDQUOT
];

impl Run {
    fn output(self) -> Option<Vec<u8>> {
        match self {
            Run::Done(b) => Some(b),
            Run::Failed | Run::Cut => None,
        }
    }

    fn of(st: std::process::ExitStatus, out: Vec<u8>, cap: usize) -> Self {
        if st.success() && out.len() <= cap {
            Run::Done(out)
        } else if st.code().is_none_or(|c| CUT_CODES.contains(&c)) {
            Run::Cut
        } else {
            Run::Failed
        }
    }
}

/// [`run_capped_stop`] that tells a run that was cut off from one that ended with an error.
pub(crate) fn run_to_end(
    cmd: &mut Command,
    limit: Duration,
    cap: usize,
    stop: Option<&std::sync::atomic::AtomicBool>,
    pause: Option<&std::sync::atomic::AtomicBool>,
) -> Run {
    run_capped_yielding(cmd, limit, cap, stop, None, pause, None)
}

/// A scan somebody waits for ends when it read nothing for this long: its disk or share does not
/// answer. Long enough for a sleeping disk to wake up.
const STALLED: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });

/// [`run_capped_hooked`] with a second stop flag, `yield_now`: a paused child is woken and killed
/// as soon as either flag is set.
fn run_capped_yielding(
    cmd: &mut Command,
    limit: Duration,
    cap: usize,
    stop: Option<&std::sync::atomic::AtomicBool>,
    yield_now: Option<&std::sync::atomic::AtomicBool>,
    pause: Option<&std::sync::atomic::AtomicBool>,
    on_pause: Option<&(dyn Fn(bool) + Sync)>,
) -> Run {
    use std::io::Read;
    let stopped = || {
        stop.is_some_and(|s| s.load(Ordering::SeqCst))
            || yield_now.is_some_and(|y| y.load(Ordering::SeqCst))
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Run::Failed;
    };
    let Some(mut so) = child.stdout.take() else {
        return Run::Failed;
    };
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut so).take(cap as u64 + 1).read_to_end(&mut b);
        b
    });
    let start = std::time::Instant::now();
    let watched = yield_now.is_some() && pause.is_none();
    let (mut read, mut read_at, mut looked) = (None, start, start);
    // Only background work comes with a pause flag; a run somebody waits for reads at full speed.
    let mut pauser = if pause.is_some() {
        crate::proc::Pauser::background()
    } else {
        crate::proc::Pauser::default()
    };
    loop {
        let want = pause.is_some_and(|p| p.load(Ordering::SeqCst)) && !stopped();
        let was_paused = pauser.is_paused();
        if was_paused && !want && !stopped() {
            // Take back what the pause gave away before the child runs again.
            on_pause.inspect(|h| h(false));
        }
        let now_paused = pauser.poll(&child, want);
        if now_paused && !was_paused {
            on_pause.inspect(|h| h(true));
        }
        if now_paused {
            if matches!(child.try_wait(), Ok(Some(_))) {
                pauser = crate::proc::Pauser::default();
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if watched && looked.elapsed() >= Duration::from_millis(250) {
            looked = std::time::Instant::now();
            let now = crate::proc::bytes_read(child.id());
            if now.is_none() || now != read {
                (read, read_at) = (now, looked);
            } else if read_at.elapsed() >= STALLED && matches!(child.try_wait(), Ok(None)) {
                tracing::warn!(
                    "a scan reads nothing any more (its disk or share does not answer), it ends"
                );
                let _ = crate::proc::kill_group(&mut child);
                return Run::Cut;
            }
        }
        let elapsed = start.elapsed().saturating_sub(pauser.paused_for());
        match child.try_wait() {
            Ok(Some(st)) => {
                return reader.join().map_or(Run::Failed, |b| Run::of(st, b, cap));
            }
            Ok(None) if elapsed < limit && !reader.is_finished() && !stopped() => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) if reader.is_finished() && elapsed < limit && !stopped() => {
                // Output closed or over the cap; wait for the exit below.
                let Ok(b) = reader.join() else {
                    return Run::Failed;
                };
                if b.len() > cap {
                    let _ = crate::proc::kill_group(&mut child);
                    return Run::Failed;
                }
                return child.wait().map_or(Run::Failed, |st| Run::of(st, b, cap));
            }
            _ => {
                let _ = crate::proc::kill_group(&mut child);
                return Run::Cut;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(kf: &[f64], d: f64) -> KeyframeIndex {
        KeyframeIndex {
            keyframes: kf.to_vec(),
            duration: d,
        }
    }

    #[test]
    fn cut_rule_uses_next_keyframe_after_target() {
        let p =
            SegmentPlan::from_keyframes(&idx(&[0.0, 2.0, 5.9, 6.0, 9.0, 12.5, 18.5], 20.0), 6.0);
        let starts: Vec<f64> = p.segments.iter().map(|s| s.start).collect();
        assert_eq!(starts, vec![0.0, 6.0, 12.5, 18.5]);
        let sum: f64 = p.segments.iter().map(|s| s.dur).sum();
        assert!((sum - 20.0).abs() < 1e-9);
    }

    #[test]
    fn a_few_ms_of_tail_make_no_extra_segment() {
        // 120.006 s: ffmpeg writes 20 files (the last frame ends at 120.0), not 21.
        let p = SegmentPlan::uniform(120.006, 6.0);
        assert_eq!(p.len(), 20);
        let sum: f64 = p.segments.iter().map(|s| s.dur).sum();
        assert!((sum - 120.006).abs() < 1e-9);
        assert_eq!(SegmentPlan::uniform(120.0, 6.0).len(), 20);
        assert_eq!(SegmentPlan::uniform(120.3, 6.0).len(), 21);
        assert_eq!(SegmentPlan::uniform(0.1, 6.0).len(), 1);
        assert_eq!(SegmentPlan::uniform(0.0, 6.0).len(), 1);
    }

    #[test]
    fn long_gop_gives_long_segment() {
        let p = SegmentPlan::from_keyframes(&idx(&[0.0, 10.0, 20.0], 25.0), 6.0);
        assert_eq!(p.len(), 3);
        assert!((p.segments[0].dur - 10.0).abs() < 1e-9);
    }

    #[test]
    fn playlist_has_required_tags() {
        let p = SegmentPlan::uniform(13.0, 6.0);
        let t = playlist(&p, "hls1/main/", "?PlaySessionId=a");
        assert!(t.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
        assert!(t.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
        assert!(t.contains("#EXT-X-MAP:URI=\"hls1/main/-1.mp4?PlaySessionId=a\""));
        assert!(t.contains("#EXT-X-TARGETDURATION:6"));
        assert!(t.trim_end().ends_with("#EXT-X-ENDLIST"));
        assert_eq!(t.matches("#EXTINF").count(), 3);
        assert!(t.contains("#EXTINF:1.000000,\nhls1/main/2.mp4?PlaySessionId=a"));
    }

    #[test]
    fn the_place_a_player_begins_at_gets_a_short_segment_of_its_own() {
        let k: Vec<f64> = (0..100).map(f64::from).collect();
        let p = SegmentPlan::for_start(&idx(&k, 100.0), 40.7);
        let s = p.segments[p.index_at(40.7) as usize];
        assert_eq!((s.start, s.dur), (40.0, 3.0));
        assert!(p.segments.iter().all(|s| s.dur <= 3.0));
        let whole: f64 = p.segments.iter().map(|s| s.dur).sum();
        assert!((whole - 100.0).abs() < 1e-6, "nothing is left out");
        // Few keyframes: the file decides.
        let p = SegmentPlan::for_start(&idx(&[0.0, 10.0, 20.0], 30.0), 25.0);
        assert_eq!(p.len(), 3);
        let long = 5.0 * 3600.0;
        let k: Vec<f64> = (0..18_000).map(f64::from).collect();
        assert_eq!(SegmentPlan::for_start(&idx(&k, long), 0.0).len(), 3000);
    }

    #[test]
    fn a_landing_is_known_only_where_no_other_keyframe_is_in_reach() {
        let k = [0.0, 2.0, 4.0, 4.4, 8.0];
        assert!(landing_is_known(&k, 2.0));
        assert!(landing_is_known(&k, 8.0), "the last one");
        assert!(!landing_is_known(&k, 4.0), "4.4 is too close");
        assert!(!landing_is_known(&k, 3.0), "no keyframe");
        assert!(!landing_is_known(&[], 0.0));
        // The file starts at 1.6: ffmpeg aims at 3.7 for the keyframe at 2.0 and could take 3.6.
        assert!(!landing_is_known(&[1.6, 2.0, 3.6], 2.0));
    }

    #[test]
    fn parse_landing_reads_first_packet() {
        let o = "#tb 0: 1/1000\n0,      27920,      28000,       40,     5396, 0xfd23a78a\n";
        assert_eq!(parse_landing(o), Some(28.0));
        assert_eq!(parse_landing(""), None);
    }

    #[test]
    fn parse_probe_picks_keyframes_only() {
        let o = "packet,0.000000,K__\npacket,0.040000,___\npacket,2.000000,K__\nformat,10.5\n";
        let i = parse_probe(o);
        assert_eq!(i.keyframes, vec![0.0, 2.0]);
        assert!((i.duration - 10.5).abs() < 1e-9);
    }

    #[cfg(unix)]
    #[test]
    fn paused_time_does_not_count_against_the_limit() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let pause = AtomicBool::new(true);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 0.3; echo ok"]);
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                pause.store(false, Ordering::SeqCst);
            });
            run_capped_stop(&mut cmd, Duration::from_secs(1), 100, None, Some(&pause))
        });
        assert_eq!(out.as_deref(), Some(&b"ok\n"[..]));
    }

    /// The scan of a play start holds one of the few conversion places. On a share that does not
    /// answer it reads nothing and must give up long before its 15 minutes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_scan_that_reads_nothing_any_more_gives_up() {
        let d = tempfile::tempdir().unwrap();
        let probe = d.path().join("ffprobe");
        // Written by a process of its own: a file open for writing here is inherited by whatever
        // another test starts, and then it can not be executed ("Text file busy").
        let ok = Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg("#!/bin/sh\nsleep 20\n")
            .arg(&probe)
            .status();
        assert!(ok.unwrap().success());
        let t = std::time::Instant::now();
        let r = scan(
            &probe,
            &d.path().join("a.mp4"),
            ScanCtl::default(),
            &AtomicBool::new(false),
        );
        assert!(r.is_err());
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    }
}
