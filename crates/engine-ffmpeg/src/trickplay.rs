//! Trickplay: scrub preview sheets (ZIELE 2b). Jellyfin-compatible format: 320 px wide
//! thumbnails, 10x10 tiles, one thumbnail per 10 s, mjpeg. Only keyframes are decoded
//! (`-skip_frame nokey`), so the cost is a fraction of a full decode. Nothing from a request
//! reaches argv: the input is a server-resolved path, every number is a constant or derived.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_domain::EngineError;
use serde::{Deserialize, Serialize};

use crate::HwInfo;
use crate::argv::{FORMAT_WHITELIST, Hw, file_arg, hw_input_args, s};

pub const INTERVAL_MS: u32 = 10_000;
pub const TILE: u32 = 10;
pub const DEFAULT_WIDTH: u32 = 320;
/// Widths a client may ask for; only generated ones answer.
pub const MAX_WIDTH: u32 = 3840;
/// A sheet count beyond this is a broken duration, not a film.
const MAX_SHEETS: u32 = 2_000;
const MJPEG_QUALITY: &str = "4";
/// Hard cap of one sheet for ffmpeg (`-fs`); a 3200x1800 sheet at q4 is about 600 KB.
const SHEET_MAX_BYTES: u64 = 4 << 20;

/// Geometry of one trickplay set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub tile_w: u32,
    pub tile_h: u32,
    pub count: u32,
    pub interval_ms: u32,
}

impl Layout {
    /// `None` for a source without usable size or duration, or an absurd length.
    pub fn new(duration_ms: i64, src_w: u32, src_h: u32, width: u32) -> Option<Layout> {
        if duration_ms <= 0 || src_w == 0 || src_h == 0 || !(16..=MAX_WIDTH).contains(&width) {
            return None;
        }
        let width = width & !1;
        let height = (u64::from(width) * u64::from(src_h) / u64::from(src_w)).max(2) as u32 & !1;
        let count = u32::try_from((duration_ms as u64).div_ceil(u64::from(INTERVAL_MS))).ok()?;
        let l = Layout {
            width,
            height,
            tile_w: TILE,
            tile_h: TILE,
            count,
            interval_ms: INTERVAL_MS,
        };
        (l.sheets() <= MAX_SHEETS).then_some(l)
    }

    pub fn per_sheet(&self) -> u32 {
        self.tile_w * self.tile_h
    }

    pub fn sheets(&self) -> u32 {
        self.count.div_ceil(self.per_sheet())
    }

    /// Expected disk use of the whole set: about 0.11 byte per pixel of a sheet (~600 KB at 320 px).
    pub fn estimate_bytes(&self) -> u64 {
        let px = u64::from(self.width) * u64::from(self.height) * u64::from(self.per_sheet());
        u64::from(self.sheets()) * (px / 9).max(100_000)
    }

    /// Seconds one full sheet covers.
    pub fn sheet_secs(&self) -> u32 {
        self.per_sheet() * self.interval_ms / 1000
    }

    /// Sheet index and tile position of the thumbnail at `ms`.
    pub fn locate(&self, ms: u64) -> (u32, u32, u32) {
        let slot = u32::try_from(ms / u64::from(self.interval_ms))
            .unwrap_or(u32::MAX)
            .min(self.count.saturating_sub(1));
        let n = slot % self.per_sheet();
        (slot / self.per_sheet(), n % self.tile_w, n / self.tile_w)
    }
}

/// One slot of the preview: the keyframe that serves it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    pub slot: u32,
    pub keyframe: f64,
    /// Seconds between the slot time and the keyframe.
    pub distance: f64,
}

/// For each 10 s slot the keyframe nearest to the slot time (`keyframes` sorted, seconds).
/// A film without keyframes gives no picks.
pub fn pick_keyframes(keyframes: &[f64], count: u32, interval_ms: u32) -> Vec<Pick> {
    if keyframes.is_empty() {
        return Vec::new();
    }
    (0..count)
        .map(|slot| {
            let t = f64::from(slot) * f64::from(interval_ms) / 1000.0;
            let i = keyframes.partition_point(|k| *k < t);
            let best = [i.checked_sub(1), Some(i)]
                .into_iter()
                .flatten()
                .filter_map(|j| keyframes.get(j).copied())
                .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
                .unwrap_or(keyframes[0]);
            Pick {
                slot,
                keyframe: best,
                distance: (best - t).abs(),
            }
        })
        .collect()
}

/// The graphics chip that decodes and scales the pictures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub hw: Hw,
    pub device: PathBuf,
}

impl Gpu {
    /// The chip for a source, only when a real run at start proved that it decodes this codec.
    /// An Intel chip is used through VAAPI, which gives plain pictures back without a QSV session.
    pub fn for_source(info: &HwInfo, codec: &str, ten_bit: bool) -> Option<Gpu> {
        if !info.can_hw_decode(codec, ten_bit) {
            return None;
        }
        let hw = match info.hw() {
            Hw::Qsv | Hw::Vaapi => Hw::Vaapi,
            Hw::Nvenc => Hw::Nvenc,
            Hw::None => return None,
        };
        Some(Gpu {
            hw,
            device: info.device.clone().unwrap_or_default(),
        })
    }
}

/// The ffmpeg argument vector: keyframes only, one picture per interval, tiled, mjpeg. With a
/// [`Gpu`] the chip decodes and scales, and only the small pictures come back to the CPU.
pub fn build_argv(input: &Path, l: &Layout, out_dir: &Path, gpu: Option<&Gpu>) -> Vec<OsString> {
    let secs = f64::from(l.interval_ms) / 1000.0;
    let (w, h) = (l.width, l.height);
    let scale = match gpu.map(|g| g.hw) {
        Some(Hw::Nvenc) => {
            format!("scale_cuda=w={w}:h={h}:format=nv12,hwdownload,format=nv12")
        }
        Some(_) => format!("scale_vaapi=w={w}:h={h}:format=nv12,hwdownload,format=nv12"),
        None => format!("scale={w}:{h}:flags=bilinear"),
    };
    let vf = format!("fps=1/{secs},{scale},tile={}x{}", l.tile_w, l.tile_h);
    let mut a = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-threads"),
        s("1"),
        s("-filter_threads"),
        s("1"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
    ];
    if let Some(g) = gpu {
        hw_input_args(g.hw, &g.device, true, &mut a);
    }
    a.extend([
        s("-skip_frame"),
        s("nokey"),
        s("-i"),
        file_arg(input),
        s("-an"),
        s("-sn"),
        s("-dn"),
        s("-map"),
        s("0:v:0"),
        s("-vf"),
        s(&vf),
        s("-frames:v"),
        s(l.sheets().to_string()),
        s("-c:v"),
        s("mjpeg"),
        s("-q:v"),
        s(MJPEG_QUALITY),
        s("-fs"),
        s(SHEET_MAX_BYTES.to_string()),
        s("-f"),
        s("image2"),
        s("-start_number"),
        s("0"),
        out_dir.join("%d.jpg").into_os_string(),
    ]);
    a
}

/// What the cache keeps next to the sheets, and what the API reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub thumbnail_count: u32,
    pub interval_ms: u32,
    pub bandwidth: u64,
    /// Source identity, so a changed file is generated again.
    pub size: u64,
    pub mtime_ns: i64,
}

/// `#EXT-X-IMAGES-ONLY` playlist as Jellyfin writes it. `suffix` is an already validated query
/// string (`?api_key=...` or empty).
pub fn playlist(info: &Info, suffix: &str) -> String {
    let per = info.tile_width * info.tile_height;
    let sheets = info.thumbnail_count.div_ceil(per);
    let secs = f64::from(info.interval_ms) / 1000.0;
    let mut o = String::from("#EXTM3U\n#EXT-X-VERSION:7\n");
    o.push_str(&format!(
        "#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-IMAGES-ONLY\n",
        (u64::from(per) * u64::from(info.interval_ms)).div_ceil(1000)
    ));
    for i in 0..sheets {
        let thumbs = (info.thumbnail_count - i * per).min(per);
        o.push_str(&format!(
            "#EXTINF:{:.6},\n#EXT-X-TILES:RESOLUTION={}x{},LAYOUT={}x{},DURATION={:.3}\n{i}.jpg{suffix}\n",
            f64::from(thumbs) * secs,
            info.width,
            info.height,
            info.tile_width,
            info.tile_height,
            secs
        ));
    }
    o.push_str("#EXT-X-ENDLIST\n");
    o
}

pub fn set_dir(cache: &Path, file_id: &str, width: u32) -> PathBuf {
    cache
        .join("trickplay")
        .join(file_id)
        .join(width.to_string())
}

impl Info {
    /// A cache file is not trusted: absurd geometry would divide by zero or build huge playlists.
    pub fn is_sane(&self) -> bool {
        (1..=32).contains(&self.tile_width)
            && (1..=32).contains(&self.tile_height)
            && (1..=MAX_WIDTH).contains(&self.width)
            && (1..=MAX_WIDTH).contains(&self.height)
            && self.interval_ms > 0
            && self.thumbnail_count <= MAX_SHEETS * 100
    }
}

pub fn read_info(dir: &Path) -> Option<Info> {
    let raw = std::fs::read(dir.join("info.json")).ok()?;
    if raw.len() > 4096 {
        return None;
    }
    serde_json::from_slice::<Info>(&raw)
        .ok()
        .filter(Info::is_sane)
}

/// Why a file gets no set: remembered next to where the set would be, so the enqueue pass does
/// not queue it again until the file changes (`until_ms`) or the time is up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Failed {
    size: u64,
    mtime_ns: i64,
    until_ms: i64,
    /// Why (short, English); marks written before the task board showed it have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Writes `<dir>/failed.json`. `until_ms` is `i64::MAX` for a failure that will not go away.
pub fn mark_failed(dir: &Path, size: u64, mtime_ns: i64, until_ms: i64) {
    mark_failed_why(dir, size, mtime_ns, until_ms, "");
}

/// [`mark_failed`] with the reason the task board shows next to the title (empty = unknown).
pub fn mark_failed_why(dir: &Path, size: u64, mtime_ns: i64, until_ms: i64, why: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(b) = serde_json::to_vec(&Failed {
        size,
        mtime_ns,
        until_ms,
        reason: (!why.is_empty()).then(|| why.chars().take(200).collect()),
    }) {
        let _ = std::fs::write(dir.join("failed.json"), b);
    }
}

/// True when this exact source failed before and the mark has not run out.
pub fn is_marked_failed(dir: &Path, size: u64, mtime_ns: i64, now_ms: i64) -> bool {
    let Ok(raw) = std::fs::read(dir.join("failed.json")) else {
        return false;
    };
    serde_json::from_slice::<Failed>(&raw)
        .is_ok_and(|f| f.size == size && f.mtime_ns == mtime_ns && now_ms < f.until_ms)
}

/// The reason of a live failure mark for this exact source: `None` when there is no such mark,
/// `Some("")` when the mark carries no reason.
pub fn failed_reason(dir: &Path, size: u64, mtime_ns: i64, now_ms: i64) -> Option<String> {
    let raw = std::fs::read(dir.join("failed.json")).ok()?;
    let f = serde_json::from_slice::<Failed>(&raw).ok()?;
    (f.size == size && f.mtime_ns == mtime_ns && now_ms < f.until_ms)
        .then(|| f.reason.unwrap_or_default())
}

/// True when a finished set for this exact source exists.
pub fn is_current(dir: &Path, size: u64, mtime_ns: i64) -> bool {
    read_info(dir).is_some_and(|i| i.size == size && i.mtime_ns == mtime_ns)
}

/// Runs ffmpeg for one file into `<dir>.tmp`, then swaps it in. `low_io` puts `ionice -c3`
/// in front when the caller found that tool. Blocking; the caller owns niceness and the thread.
/// `stop` kills ffmpeg (whole group) at shutdown; the work folder may not grow beyond three times
/// the estimate. With a [`Gpu`] the chip does the work; when it refuses the film, or makes fewer
/// sheets than the film has, the CPU does it again.
#[allow(clippy::too_many_arguments)] // one call site; a struct would only rename the arguments
pub fn generate(
    ffmpeg: &Path,
    low_io: bool,
    gpu: Option<&Gpu>,
    input: &Path,
    l: &Layout,
    size: u64,
    mtime_ns: i64,
    dir: &Path,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<Info, EngineError> {
    let tmp = dir.with_extension("tmp");
    if gpu.is_some() {
        let r = run(ffmpeg, low_io, gpu, input, l, dir, limit, stop, pause);
        let why = match r {
            Ok(()) if sheets_in(&tmp, l).0 == l.sheets() => {
                return finish(l, size, mtime_ns, dir);
            }
            Ok(()) => "fewer sheets than expected".to_owned(),
            Err(e) if stop.load(Ordering::SeqCst) => return Err(e),
            Err(e) => e.to_string(),
        };
        tracing::info!(error = %why, "trickplay: the graphics chip did not make this one, the CPU does");
    }
    run(ffmpeg, low_io, None, input, l, dir, limit, stop, pause)?;
    finish(l, size, mtime_ns, dir)
}

/// The run of sheets 0..n in `tmp`, and the size of the largest.
fn sheets_in(tmp: &Path, l: &Layout) -> (u32, u64) {
    let (mut produced, mut max_bytes) = (0_u32, 0_u64);
    while produced < l.sheets() {
        match std::fs::metadata(tmp.join(format!("{produced}.jpg"))) {
            Ok(m) if m.len() > 0 => max_bytes = max_bytes.max(m.len()),
            _ => break,
        }
        produced += 1;
    }
    (produced, max_bytes)
}

/// One ffmpeg run into `<dir>.tmp`; the folder is gone again when it fails.
#[allow(clippy::too_many_arguments)]
fn run(
    ffmpeg: &Path,
    low_io: bool,
    gpu: Option<&Gpu>,
    input: &Path,
    l: &Layout,
    dir: &Path,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), EngineError> {
    let io = |e: std::io::Error| EngineError::Io(e.to_string());
    let tmp = dir.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(io)?;
    let args = build_argv(input, l, &tmp, gpu);
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(args);
    // ffmpeg's own error lines go to a file beside the work folder, so a failure can say why.
    let err_log = dir.with_extension("err");
    let mut child = crate::proc::spawn_group_logged(&mut cmd, Some(&err_log)).map_err(io)?;
    let start = Instant::now();
    let hard_cap = l.estimate_bytes().saturating_mul(3);
    let mut last_size_check = Instant::now();
    let mut pauser = crate::proc::Pauser::background();
    let status = loop {
        let paused = pauser.poll(
            &child,
            pause.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst),
        );
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(_) => {
                crate::proc::kill_group(&mut child);
                let _ = std::fs::remove_dir_all(&tmp);
                let _ = std::fs::remove_file(&err_log);
                return Err(EngineError::Io("trickplay ffmpeg wait failed".into()));
            }
        }
        let why = if stop.load(Ordering::SeqCst) {
            Some("trickplay stopped")
        } else if paused {
            None
        } else if start.elapsed().saturating_sub(pauser.paused_for()) >= limit {
            Some("trickplay ffmpeg timed out")
        } else if last_size_check.elapsed() >= Duration::from_millis(500) {
            last_size_check = Instant::now();
            (dir_bytes(&tmp) > hard_cap).then_some("trickplay output too large")
        } else {
            None
        };
        if let Some(why) = why {
            crate::proc::kill_group(&mut child);
            let _ = std::fs::remove_dir_all(&tmp);
            let _ = std::fs::remove_file(&err_log);
            return Err(EngineError::Io(why.into()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let why = crate::proc::tail_text(&err_log, 300);
    let _ = std::fs::remove_file(&err_log);
    if !status.success() {
        let _ = std::fs::remove_dir_all(&tmp);
        let code = status
            .code()
            .map_or_else(|| "signal".to_owned(), |c| c.to_string());
        let last = why.lines().last().unwrap_or("").trim();
        return Err(EngineError::Io(if last.is_empty() {
            format!("trickplay ffmpeg failed (exit {code})")
        } else {
            format!("trickplay ffmpeg failed (exit {code}): {last}")
        }));
    }
    Ok(())
}

/// Checks the sheets in `<dir>.tmp` and swaps them in for the old set.
fn finish(l: &Layout, size: u64, mtime_ns: i64, dir: &Path) -> Result<Info, EngineError> {
    let io = |e: std::io::Error| EngineError::Io(e.to_string());
    let tmp = dir.with_extension("tmp");
    let old = dir.with_extension("old");
    let _ = std::fs::remove_dir_all(&old);
    // The sheets ffmpeg really wrote decide (the probed duration can be longer than the stream):
    // the set is the run of sheets 0..n, and the thumbnail count follows from it.
    let (produced, max_bytes) = sheets_in(&tmp, l);
    if produced == 0 {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(EngineError::Io("trickplay produced no sheet".into()));
    }
    if produced < l.sheets() {
        tracing::info!(
            expected = l.sheets(),
            produced,
            "trickplay: ffmpeg wrote fewer sheets than the probed duration promised"
        );
    }
    // Sheets past the last one ffmpeg wrote are left out of the set and the playlist.
    let count = l.count.min(produced * l.per_sheet());
    let info = Info {
        width: l.width,
        height: l.height,
        tile_width: l.tile_w,
        tile_height: l.tile_h,
        thumbnail_count: count,
        interval_ms: l.interval_ms,
        bandwidth: (max_bytes * 8)
            .div_ceil(u64::from(l.sheet_secs()).max(1))
            .max(1),
        size,
        mtime_ns,
    };
    std::fs::write(
        tmp.join("info.json"),
        serde_json::to_vec(&info).map_err(|e| EngineError::Io(e.to_string()))?,
    )
    .map_err(io)?;
    // The old set is renamed aside first, so a reader never finds a half-deleted folder.
    let had_old = std::fs::rename(dir, &old).is_ok();
    if let Err(e) = std::fs::rename(&tmp, dir) {
        if had_old {
            let _ = std::fs::rename(&old, dir);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(io(e));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(info)
}

/// [`generate`], but every failure that is not a stop leaves a `failed.json` mark for
/// `retry_after_ms` and answers `Ok(None)`, so the job ends and is not queued again until the
/// mark runs out or the file changes. A stop (shutdown, watchdog) stays an `Err`: that retries.
#[allow(clippy::too_many_arguments)]
pub fn generate_or_mark(
    ffmpeg: &Path,
    low_io: bool,
    gpu: Option<&Gpu>,
    input: &Path,
    l: &Layout,
    size: u64,
    mtime_ns: i64,
    dir: &Path,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
    now_ms: i64,
    retry_after_ms: i64,
) -> Result<Option<Info>, EngineError> {
    match generate(
        ffmpeg, low_io, gpu, input, l, size, mtime_ns, dir, limit, stop, pause,
    ) {
        Ok(info) => Ok(Some(info)),
        Err(e) if stop.load(Ordering::SeqCst) => Err(e),
        Err(e) => {
            let file = input.file_name().map(|n| n.to_string_lossy().into_owned());
            tracing::warn!(error = %e, file = file.as_deref().unwrap_or(""), "trickplay failed, not tried again for a day");
            mark_failed_why(
                dir,
                size,
                mtime_ns,
                now_ms.saturating_add(retry_after_ms),
                &e.to_string(),
            );
            Ok(None)
        }
    }
}

fn dir_bytes(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_bytes(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Limit of a small cache: 10 % of what is free plus what it already uses.
pub fn cap_bytes(root: &Path, used: u64) -> u64 {
    crate::proc::free_bytes(root).map_or(u64::MAX, |f| f.saturating_add(used) / 10)
}

/// Why a title has no set when the disk is the reason: the text of its `failed.json`.
pub const NO_ROOM: &str = "no room in the cache";

/// The disk the sets lie on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
}

impl Disk {
    /// `None` when the system does not say; then nothing is held back and nothing removed.
    pub fn of(dir: &Path) -> Option<Self> {
        let (free, total) = crate::proc::disk_bytes(dir)?;
        Some(Disk { free, total })
    }

    /// What new sets leave free: a tenth of the disk, 10 to 50 GB, on a small disk a quarter.
    fn left_free(self) -> u64 {
        const GB: u64 = 1 << 30;
        (self.total / 10)
            .clamp(10 * GB, 50 * GB)
            .min(self.total / 4)
    }

    /// A set of `need` bytes may be made beside the `used` ones. On a disk that is nearly full
    /// the sets still get a tenth of what they and the free space are together.
    fn takes(self, used: impl Fn() -> u64, need: u64) -> bool {
        self.free >= self.left_free().saturating_add(need) || {
            let used = used();
            used.saturating_add(need) <= self.free.saturating_add(used) / 10
        }
    }

    /// Sets have to go. Both limits are twice as far as those of [`Disk::takes`], so what was made
    /// yesterday is not removed today because a few gigabytes came or went.
    fn is_short(self, used: u64) -> bool {
        self.free < self.left_free() / 2 && used > self.free.saturating_add(used) / 5
    }
}

/// One title's folder below the root.
struct Kept {
    worth: i64,
    bytes: u64,
    path: PathBuf,
}

/// The folders that hold a set, what is watched least and oldest first. Only real directories one
/// level below `root`; `worth` says what a file is worth, and a file it does not know is worth nothing.
fn kept_sets(root: &Path, worth: &HashMap<String, i64>) -> Vec<Kept> {
    let mut sets: Vec<Kept> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !infos(&e.path()).is_empty())
        .map(|e| Kept {
            worth: worth_of(worth, &e.path()),
            bytes: dir_bytes(&e.path()),
            path: e.path(),
        })
        .collect();
    sets.sort_by(|a, b| (a.worth, &a.path).cmp(&(b.worth, &b.path)));
    sets
}

fn worth_of(worth: &HashMap<String, i64>, file_dir: &Path) -> i64 {
    file_dir
        .file_name()
        .and_then(|n| worth.get(n.to_str()?))
        .copied()
        .unwrap_or(0)
}

/// The sets of one file with their folders (one per width).
fn infos(file_dir: &Path) -> Vec<(PathBuf, Info)> {
    std::fs::read_dir(file_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.path(), read_info(&e.path())?)))
        .collect()
}

/// Removes a title's sets and leaves the reason in their place.
fn remove_for_room(file_dir: &Path, until_ms: i64) -> bool {
    let sets = infos(file_dir);
    if std::fs::remove_dir_all(file_dir).is_err() {
        return false;
    }
    for (dir, i) in sets {
        mark_failed_why(&dir, i.size, i.mtime_ns, until_ms, NO_ROOM);
    }
    true
}

/// Makes room below `root` for a set of about `need` bytes in `file_dir`. When the disk takes no
/// more, titles that are worth less give theirs up, and only when that is enough. `false`: skip
/// the file, nothing was removed. A title that gave way is asked for again after `until_ms`; it
/// gets its pictures back when there is room or when it is worth more by then.
pub fn make_room(
    root: &Path,
    file_dir: &Path,
    need: u64,
    disk: Option<Disk>,
    worth: impl FnOnce() -> HashMap<String, i64>,
    until_ms: i64,
) -> bool {
    let Some(disk) = disk else {
        return true;
    };
    // An older set of the same file is replaced.
    let need = need.saturating_sub(dir_bytes(file_dir));
    if disk.takes(|| dir_bytes(root), need) {
        return true;
    }
    if disk.is_short(dir_bytes(root)) {
        return false;
    }
    let worth = worth();
    let mine = worth_of(&worth, file_dir);
    let mut go = Vec::new();
    let mut bytes = 0_u64;
    for s in kept_sets(root, &worth) {
        if bytes >= need || s.worth >= mine {
            break;
        }
        if s.path != file_dir {
            bytes += s.bytes;
            go.push(s.path);
        }
    }
    bytes >= need && go.iter().all(|p| remove_for_room(p, until_ms))
}

/// The regular look at the sets: those of files the library no longer has go, and while the disk is
/// short the ones that are worth least. `disk` is asked again after each. Returns how many sets
/// went and the bytes that stay.
pub fn tend(
    root: &Path,
    worth: &HashMap<String, i64>,
    disk: impl Fn() -> Option<Disk>,
    until_ms: i64,
) -> (usize, u64) {
    let mut removed = 0;
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let known = e
            .file_name()
            .to_str()
            .is_some_and(|n| worth.contains_key(n));
        if !known
            && e.file_type().is_ok_and(|t| t.is_dir())
            && std::fs::remove_dir_all(e.path()).is_ok()
        {
            removed += 1;
        }
    }
    let mut used = dir_bytes(root);
    let short = |used| disk().is_some_and(|d| d.is_short(used));
    if short(used) {
        for s in kept_sets(root, worth) {
            if !short(used) {
                break;
            }
            if remove_for_room(&s.path, until_ms) {
                used = used.saturating_sub(s.bytes);
                removed += 1;
            }
        }
    }
    (removed, used)
}

/// Removes the oldest plain files directly in `dir` until the total is within `cap` (the
/// fingerprint cache). Symlinks and folders are left alone.
pub fn evict_oldest_files(dir: &Path, cap: u64) -> usize {
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if let Ok(m) = std::fs::symlink_metadata(e.path())
            && m.is_file()
        {
            files.push((
                m.modified().unwrap_or(std::time::UNIX_EPOCH),
                m.len(),
                e.path(),
            ));
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    let mut removed = 0;
    for (_, bytes, p) in files {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(bytes);
            removed += 1;
        }
    }
    removed
}

/// Bytes below `p`, recursive.
pub fn used_bytes(p: &Path) -> u64 {
    dir_bytes(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn layout_math_for_a_two_hour_film() {
        let l = Layout::new(7_200_000, 1920, 1080, 320).expect("layout");
        assert_eq!((l.width, l.height), (320, 180));
        assert_eq!(l.count, 720);
        assert_eq!(l.sheets(), 8);
        assert_eq!(l.sheet_secs(), 1000);
    }

    #[test]
    fn odd_sizes_are_made_even_and_bad_input_refused() {
        let l = Layout::new(25_000, 1000, 333, 321).expect("layout");
        assert_eq!((l.width % 2, l.height % 2), (0, 0));
        assert_eq!(l.count, 3);
        assert!(Layout::new(0, 1920, 1080, 320).is_none());
        assert!(Layout::new(1000, 0, 1080, 320).is_none());
        assert!(Layout::new(1000, 1920, 1080, 10).is_none());
        assert!(Layout::new(i64::MAX / 4, 1920, 1080, 320).is_none());
    }

    #[test]
    fn exact_multiple_of_the_interval_has_no_extra_slot() {
        assert_eq!(Layout::new(20_000, 16, 9, 320).map(|l| l.count), Some(2));
        assert_eq!(Layout::new(20_001, 16, 9, 320).map(|l| l.count), Some(3));
    }

    #[test]
    fn locate_finds_sheet_and_tile() {
        let l = Layout::new(7_200_000, 1920, 1080, 320).unwrap();
        assert_eq!(l.locate(0), (0, 0, 0));
        assert_eq!(l.locate(95_000), (0, 9, 0));
        assert_eq!(l.locate(100_000), (0, 0, 1));
        assert_eq!(l.locate(1_000_000), (1, 0, 0));
        assert_eq!(l.locate(u64::MAX), (7, 9, 1));
    }

    #[test]
    fn slots_pick_the_nearest_keyframe() {
        let kf = [0.0, 4.0, 12.5, 31.0, 60.0];
        let p = pick_keyframes(&kf, 7, 10_000);
        let got: Vec<f64> = p.iter().map(|p| p.keyframe).collect();
        assert_eq!(got, vec![0.0, 12.5, 12.5, 31.0, 31.0, 60.0, 60.0]);
        assert!((p[1].distance - 2.5).abs() < 1e-9);
        assert!(pick_keyframes(&[], 3, 10_000).is_empty());
    }

    #[test]
    fn argv_has_only_server_values() {
        let l = Layout::new(7_200_000, 1920, 1080, 320).unwrap();
        let a = build_argv(Path::new("/media/a b.mkv"), &l, Path::new("/cache/t"), None);
        let j: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(j.contains(&"file:/media/a b.mkv".to_owned()));
        assert!(j.contains(&"nokey".to_owned()));
        assert!(j.contains(&"fps=1/10,scale=320:180:flags=bilinear,tile=10x10".to_owned()));
        assert_eq!(j.last().map(String::as_str), Some("/cache/t/%d.jpg"));
        assert!(
            j.windows(2)
                .any(|w| w == ["-protocol_whitelist", "file,pipe"])
        );
        // One decoder thread and one filter thread: the job never takes more than one core.
        assert!(j.windows(2).any(|w| w == ["-threads", "1"]));
        assert!(j.windows(2).any(|w| w == ["-filter_threads", "1"]));
    }

    #[test]
    fn playlist_lists_every_sheet_with_its_length() {
        let info = Info {
            width: 320,
            height: 180,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: 130,
            interval_ms: 10_000,
            bandwidth: 1,
            size: 0,
            mtime_ns: 0,
        };
        let p = playlist(&info, "?api_key=abc");
        assert!(p.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n"));
        assert!(p.contains("#EXT-X-IMAGES-ONLY"));
        assert!(p.contains("#EXTINF:1000.000000,"));
        assert!(p.contains("#EXTINF:300.000000,"));
        assert!(p.contains("#EXT-X-TILES:RESOLUTION=320x180,LAYOUT=10x10,DURATION=10.000"));
        assert!(p.contains("\n1.jpg?api_key=abc\n"));
        assert!(!p.contains("\n2.jpg"));
        assert!(p.ends_with("#EXT-X-ENDLIST\n"));
    }

    const GB: u64 = 1 << 30;

    fn set_of(root: &Path, name: &str, bytes: usize) -> PathBuf {
        let d = root.join(name).join("320");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("0.jpg"), vec![0_u8; bytes]).unwrap();
        let info = Info {
            width: 320,
            height: 180,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: 10,
            interval_ms: 10_000,
            bandwidth: 1,
            size: 7,
            mtime_ns: 8,
        };
        std::fs::write(d.join("info.json"), serde_json::to_vec(&info).unwrap()).unwrap();
        root.join(name)
    }

    fn worth(of: &[(&str, i64)]) -> HashMap<String, i64> {
        of.iter().map(|(n, w)| ((*n).to_owned(), *w)).collect()
    }

    fn has(root: &Path, name: &str) -> bool {
        read_info(&root.join(name).join("320")).is_some()
    }

    #[test]
    fn the_limit_grows_with_the_disk() {
        let big = Disk {
            free: 2_000 * GB,
            total: 8_000 * GB,
        };
        // Far more than the 10 GB it was before.
        assert!(big.takes(|| 400 * GB, 5 << 20));
        assert!(!big.is_short(400 * GB));
        let tight = Disk {
            free: 30 * GB,
            total: 4_000 * GB,
        };
        assert!(tight.takes(|| 2 * GB, 5 << 20), "a tenth stays allowed");
        assert!(!tight.takes(|| 4 * GB, 5 << 20));
        assert!(!tight.is_short(4 * GB), "what is there stays");
        let full = Disk {
            free: 10 * GB,
            total: 4_000 * GB,
        };
        assert!(full.is_short(4 * GB));
        let card = Disk {
            free: 9 * GB,
            total: 32 * GB,
        };
        assert!(card.takes(|| 5 * GB, 5 << 20));
    }

    #[test]
    fn a_short_disk_keeps_what_is_worth_most_and_says_why_the_rest_went() {
        let t = tempfile::tempdir().unwrap();
        for n in ["old", "seen", "new"] {
            set_of(t.path(), n, 1000);
        }
        let w = worth(&[("old", 1), ("seen", 9), ("new", 5)]);
        // Free space is small against the sets until two of them are gone.
        let disk = || {
            let used = dir_bytes(t.path());
            Some(Disk {
                free: if used > 2000 { 100 } else { 100_000 },
                total: 1_000_000,
            })
        };
        let (removed, kept) = tend(t.path(), &w, disk, i64::MAX);
        assert!(removed >= 1 && kept < 2500, "{removed} {kept}");
        assert!(!has(t.path(), "old"));
        assert!(has(t.path(), "seen"));
        assert_eq!(
            failed_reason(&t.path().join("old/320"), 7, 8, 0).as_deref(),
            Some(NO_ROOM)
        );
        // The next look finds nothing to do.
        assert_eq!(tend(t.path(), &w, disk, i64::MAX).0, 0);
    }

    #[test]
    fn sets_of_files_that_are_gone_from_the_library_go_and_links_stay() {
        let t = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("precious"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), t.path().join("link")).unwrap();
        set_of(t.path(), "here", 10);
        set_of(t.path(), "gone", 10);
        let (removed, _) = tend(t.path(), &worth(&[("here", 0)]), || None, 0);
        assert_eq!(removed, 1);
        assert!(has(t.path(), "here") && !t.path().join("gone").exists());
        assert!(outside.path().join("precious").exists());
        assert!(t.path().join("link").exists());
    }

    /// Nobody loses pictures only to get them back the next night.
    #[test]
    fn on_a_full_disk_a_title_gives_way_only_to_one_that_is_worth_more() {
        let t = tempfile::tempdir().unwrap();
        for n in ["a", "b"] {
            set_of(t.path(), n, 1000);
        }
        let w = || worth(&[("a", 1), ("b", 5), ("c", 3), ("d", 4)]);
        let full = Some(Disk {
            free: 15_000,
            total: 1_000_000,
        });
        let room = |n: &str, need| make_room(t.path(), &t.path().join(n), need, full, w, i64::MAX);
        assert!(!room("c", 5000), "not enough to gain");
        assert!(has(t.path(), "a"), "then nothing is removed");
        assert!(room("c", 1000));
        assert!(!has(t.path(), "a") && has(t.path(), "b"));
        set_of(t.path(), "c", 1000);
        assert!(!room("a", 1000), "the one that went does not push back");
        assert!(room("d", 1000));
        assert!(!has(t.path(), "c") && has(t.path(), "b"));
        // A new version of a file takes the place of its own old set.
        assert!(room("b", 900));
        assert!(has(t.path(), "b"));
    }

    #[test]
    fn oldest_files_go_first_and_links_stay() {
        let t = tempfile::tempdir().unwrap();
        for (n, age) in [("a", 100_u64), ("b", 10)] {
            let f = std::fs::File::create(t.path().join(n)).unwrap();
            f.set_len(1000).unwrap();
            f.set_modified(std::time::SystemTime::now() - Duration::from_secs(age * 60))
                .unwrap();
        }
        assert_eq!(evict_oldest_files(t.path(), 1500), 1);
        assert!(!t.path().join("a").exists() && t.path().join("b").exists());
    }

    #[test]
    fn estimate_matches_a_real_sheet_size() {
        let l = Layout::new(7_200_000, 1920, 1080, 320).unwrap();
        let e = l.estimate_bytes();
        assert!((4_000_000..=6_000_000).contains(&e), "{e}");
    }

    #[test]
    fn info_from_the_cache_is_checked() {
        let t = tempfile::tempdir().unwrap();
        let mut i = Info {
            width: 320,
            height: 180,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: 130,
            interval_ms: 10_000,
            bandwidth: 1,
            size: 1,
            mtime_ns: 1,
        };
        let put = |i: &Info| {
            std::fs::write(t.path().join("info.json"), serde_json::to_vec(i).unwrap()).unwrap()
        };
        put(&i);
        assert!(read_info(t.path()).is_some());
        for bad in [
            Info {
                tile_width: 0,
                ..i.clone()
            },
            Info {
                tile_height: 33,
                ..i.clone()
            },
            Info {
                interval_ms: 0,
                ..i.clone()
            },
            Info {
                width: 0,
                ..i.clone()
            },
            Info {
                thumbnail_count: MAX_SHEETS * 100 + 1,
                ..i.clone()
            },
        ] {
            put(&bad);
            assert!(read_info(t.path()).is_none(), "{bad:?}");
        }
        i.thumbnail_count = MAX_SHEETS * 100;
        put(&i);
        assert!(read_info(t.path()).is_some());
    }

    #[test]
    fn a_failure_mark_holds_for_the_same_file_only() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("f").join("320");
        assert!(!is_marked_failed(&d, 5, 6, 0));
        mark_failed(&d, 5, 6, 1000);
        assert!(is_marked_failed(&d, 5, 6, 999));
        assert!(!is_marked_failed(&d, 5, 6, 1000), "ran out");
        assert!(!is_marked_failed(&d, 5, 7, 0), "changed file");
        assert!(!is_marked_failed(&d, 6, 6, 0), "changed size");
        assert!(read_info(&d).is_none());
    }

    #[cfg(unix)]
    fn fake_ffmpeg(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("fake-ffmpeg");
        std::fs::write(
            &p,
            format!("#!/bin/sh\nfor last; do :; done\nd=$(dirname \"$last\")\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn the_stop_flag_ends_ffmpeg_quickly() {
        let t = tempfile::tempdir().unwrap();
        let ff = fake_ffmpeg(t.path(), "sleep 60");
        let l = Layout::new(60_000, 1920, 1080, 320).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            s2.store(true, Ordering::SeqCst);
        });
        let dir = t.path().join("set").join("320");
        let t0 = Instant::now();
        let r = generate(
            &ff,
            false,
            None,
            Path::new("/x"),
            &l,
            1,
            1,
            &dir,
            Duration::from_secs(60),
            &stop,
            &AtomicBool::new(false),
        );
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_secs(10));
        assert!(!dir.with_extension("tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn output_far_beyond_the_estimate_is_killed() {
        let t = tempfile::tempdir().unwrap();
        let ff = fake_ffmpeg(
            t.path(),
            "head -c 20000000 /dev/zero > \"$d/0.jpg\"; sleep 60",
        );
        let l = Layout::new(60_000, 1920, 1080, 320).unwrap();
        let dir = t.path().join("set").join("320");
        let t0 = Instant::now();
        let r = generate(
            &ff,
            false,
            None,
            Path::new("/x"),
            &l,
            1,
            1,
            &dir,
            Duration::from_secs(60),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        );
        assert!(matches!(r, Err(EngineError::Io(m)) if m.contains("too large")));
        assert!(t0.elapsed() < Duration::from_secs(10));
        assert!(!dir.with_extension("tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_set_replaces_the_old_one_without_leftovers() {
        let t = tempfile::tempdir().unwrap();
        let ff = fake_ffmpeg(t.path(), "echo jpg > \"$d/0.jpg\"");
        let l = Layout::new(60_000, 1920, 1080, 320).unwrap();
        let dir = t.path().join("set").join("320");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stale"), b"x").unwrap();
        generate(
            &ff,
            false,
            None,
            Path::new("/x"),
            &l,
            1,
            1,
            &dir,
            Duration::from_secs(60),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(dir.join("0.jpg").exists() && !dir.join("stale").exists());
        assert!(!dir.with_extension("old").exists() && !dir.with_extension("tmp").exists());
    }

    #[cfg(unix)]
    fn sheet_ffmpeg(dir: &Path, sheets: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("ffmpeg");
        let body = format!(
            "#!/bin/sh\nfor a; do last=\"$a\"; done\nout=$(dirname \"$last\")\ni=0\nwhile [ $i -lt {sheets} ]; do printf 'jpg' > \"$out/$i.jpg\"; i=$((i+1)); done\n"
        );
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn fewer_sheets_than_probed_still_make_a_set_with_a_matching_count() {
        let t = tempfile::tempdir().unwrap();
        // 25 000 s probed = 2500 thumbnails = 25 sheets; ffmpeg wrote 3.
        let l = Layout::new(25_000_000, 1920, 1080, 320).unwrap();
        assert_eq!(l.sheets(), 25);
        let ff = sheet_ffmpeg(t.path(), 3);
        let dir = t.path().join("set");
        let stop = AtomicBool::new(false);
        let info = generate(
            &ff,
            false,
            None,
            Path::new("/x.mkv"),
            &l,
            1,
            2,
            &dir,
            Duration::from_secs(30),
            &stop,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(info.thumbnail_count, 300);
        assert!(is_current(&dir, 1, 2));
        let pl = playlist(&info, "");
        assert_eq!(pl.matches("#EXTINF").count(), 3, "{pl}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_run_keeps_ffmpegs_last_error_line_as_the_reason() {
        let t = tempfile::tempdir().unwrap();
        let l = Layout::new(250_000, 1920, 1080, 320).unwrap();
        let ff = fake_ffmpeg(
            t.path(),
            "echo 'first line' >&2; echo 'Invalid data found when processing input' >&2; exit 183",
        );
        let dir = t.path().join("set");
        let stop = AtomicBool::new(false);
        let r = generate_or_mark(
            &ff,
            false,
            None,
            Path::new("/x.mkv"),
            &l,
            1,
            2,
            &dir,
            Duration::from_secs(30),
            &stop,
            &AtomicBool::new(false),
            1_000,
            DAY_MS,
        )
        .unwrap();
        assert!(r.is_none());
        let why = failed_reason(&dir, 1, 2, 1_000).unwrap();
        assert_eq!(
            why,
            "io error: trickplay ffmpeg failed (exit 183): Invalid data found when processing input"
        );
        assert!(
            !dir.with_extension("err").exists(),
            "the error file is removed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_run_without_any_sheet_writes_the_cooldown_mark() {
        let t = tempfile::tempdir().unwrap();
        let l = Layout::new(250_000, 1920, 1080, 320).unwrap();
        let ff = sheet_ffmpeg(t.path(), 0);
        let dir = t.path().join("set");
        let stop = AtomicBool::new(false);
        let r = generate_or_mark(
            &ff,
            false,
            None,
            Path::new("/x.mkv"),
            &l,
            1,
            2,
            &dir,
            Duration::from_secs(30),
            &stop,
            &AtomicBool::new(false),
            1_000,
            DAY_MS,
        )
        .unwrap();
        assert!(r.is_none());
        assert!(is_marked_failed(&dir, 1, 2, 1_000 + DAY_MS - 1));
        assert!(
            !is_marked_failed(&dir, 1, 2, 1_000 + DAY_MS),
            "cooldown ends"
        );
        // A failing binary (exit 1) is marked the same way.
        let bad = t.path().join("bad");
        std::fs::write(&bad, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir2 = t.path().join("set2");
        assert!(
            generate_or_mark(
                &bad,
                false,
                None,
                Path::new("/x.mkv"),
                &l,
                1,
                2,
                &dir2,
                Duration::from_secs(30),
                &stop,
                &AtomicBool::new(false),
                5,
                DAY_MS
            )
            .unwrap()
            .is_none()
        );
        assert!(is_marked_failed(&dir2, 1, 2, 6));
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_is_an_error_and_leaves_no_mark() {
        let t = tempfile::tempdir().unwrap();
        let l = Layout::new(250_000, 1920, 1080, 320).unwrap();
        let ff = sheet_ffmpeg(t.path(), 0);
        let dir = t.path().join("set");
        let stop = AtomicBool::new(true);
        assert!(
            generate_or_mark(
                &ff,
                false,
                None,
                Path::new("/x.mkv"),
                &l,
                1,
                2,
                &dir,
                Duration::from_secs(30),
                &stop,
                &AtomicBool::new(false),
                0,
                DAY_MS
            )
            .is_err()
        );
        assert!(!dir.join("failed.json").exists());
    }

    const DAY_MS: i64 = 24 * 3600 * 1000;

    fn intel(caps: serde_json::Value, pipeline: bool) -> HwInfo {
        let mut i = HwInfo::none("k");
        i.kind = "qsv".into();
        i.device = Some("/dev/dri/renderD128".into());
        i.caps = serde_json::from_value(caps).unwrap();
        i.pipeline = pipeline;
        i
    }

    #[test]
    fn the_chip_is_taken_only_for_what_it_proved() {
        let mut caps = crate::report::Caps::default();
        caps.hevc10.dec = crate::report::Support::Yes;
        let caps = serde_json::to_value(caps).unwrap();
        let i = intel(caps.clone(), true);
        let g = Gpu::for_source(&i, "hevc", true).unwrap();
        assert_eq!(
            (g.hw, g.device.as_path()),
            (Hw::Vaapi, Path::new("/dev/dri/renderD128"))
        );
        assert_eq!(Gpu::for_source(&i, "h264", false), None);
        assert_eq!(Gpu::for_source(&intel(caps, false), "hevc", true), None);
        assert_eq!(Gpu::for_source(&HwInfo::none("k"), "hevc", true), None);
    }

    fn chip() -> Gpu {
        Gpu {
            hw: Hw::Vaapi,
            device: "/dev/dri/renderD128".into(),
        }
    }

    #[test]
    fn with_the_chip_only_small_pictures_come_back_to_the_cpu() {
        let l = Layout::new(7_200_000, 3840, 2160, 320).unwrap();
        let a = build_argv(Path::new("/m/a.mkv"), &l, Path::new("/c/t"), Some(&chip()));
        let j: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let at = |x: &str| j.iter().position(|y| y == x).unwrap();
        assert!(at("-hwaccel") < at("-i") && at("-skip_frame") < at("-i"));
        assert!(j.contains(&"vaapi=va:/dev/dri/renderD128".to_owned()));
        assert!(
            j.contains(
                &"fps=1/10,scale_vaapi=w=320:h=180:format=nv12,hwdownload,format=nv12,tile=10x10"
                    .to_owned()
            )
        );
    }

    /// An ffmpeg that writes `cpu` sheets, and runs `on_chip` when it is asked to use the chip.
    #[cfg(unix)]
    fn picky_ffmpeg(dir: &Path, on_chip: &str, cpu: u32) -> PathBuf {
        fake_ffmpeg(
            dir,
            &format!(
                "n={cpu}\ncase \"$*\" in *hwaccel*) echo chip >> {0}/runs; {on_chip};; *) echo cpu >> {0}/runs;; esac\ni=0\nwhile [ $i -lt $n ]; do echo jpg > \"$d/$i.jpg\"; i=$((i+1)); done",
                dir.display()
            ),
        )
    }

    #[cfg(unix)]
    fn make_on_chip(ff: &Path, dir: &Path) -> Info {
        // 2500 s = 250 thumbnails = 3 sheets.
        let l = Layout::new(2_500_000, 1920, 1080, 320).unwrap();
        generate(
            ff,
            false,
            Some(&chip()),
            Path::new("/x.mkv"),
            &l,
            1,
            2,
            dir,
            Duration::from_secs(30),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_cpu_takes_over_what_the_chip_refuses_or_cuts_short() {
        for (on_chip, runs) in [
            ("n=3", "chip\n"),
            ("exit 1", "chip\ncpu\n"),
            ("n=1", "chip\ncpu\n"),
        ] {
            let t = tempfile::tempdir().unwrap();
            let ff = picky_ffmpeg(t.path(), on_chip, 3);
            let dir = t.path().join("set");
            let info = make_on_chip(&ff, &dir);
            assert_eq!(info.thumbnail_count, 250, "{on_chip}");
            assert!(is_current(&dir, 1, 2) && dir.join("2.jpg").exists());
            let did = std::fs::read_to_string(t.path().join("runs")).unwrap();
            assert_eq!(did, runs, "{on_chip}");
        }
    }
}
