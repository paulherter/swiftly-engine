//! Optimized versions (OPT-1): the admin view, the storage cap with oldest-first eviction, and
//! the serving of a pre-made HLS ladder behind a signed play session.
//!
//! The ladder files live in `<cache>/optimized/<file id>/` (`master.m3u8`, `<h>p/index.m3u8`,
//! `<h>p/init.mp4`, `<h>p/NNNNN.m4s`). The route never builds a path from the request: only
//! the three shapes above are accepted, then joined to the folder of the session's own file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_domain::{EngineError, Id, OptimizedRepo, OptimizedState, OptimizedVersion, Result};

use crate::settings::Key;
use crate::{Core, Session};

/// A client that allows this much or less (kbit/s) gets the optimized version when one exists.
pub const LOW_BANDWIDTH_KBPS: u32 = 10_000;
/// Declared rate of a ladder level in kbit/s (0 = unknown height).
pub fn level_kbps(height: u32) -> u32 {
    engine_ffmpeg::ladder::level_kbps(height)
}

/// A bandwidth test smaller than this says nothing about the line.
pub const MIN_TEST_BYTES: u64 = 256 * 1024;
/// How long a measured speed counts as "seen slow" (a week).
pub const SEEN_SLOW_MS: i64 = 7 * 24 * 3600 * 1000;
pub const DEFAULT_CAP_PERCENT: u32 = 10;
pub const MAX_CAP_PERCENT: u32 = 90;
/// How long "run now" lets the job work outside the night window.
pub const RUN_NOW_MS: i64 = 3 * 3600 * 1000;

/// Where one file's ladder lives.
pub fn version_dir(cache: &Path, file: Id) -> PathBuf {
    cache.join("optimized").join(file.to_string())
}

/// The storage cap: `percent` of the room the optimized versions could ever have, which is the
/// free space of the cache disk plus what they use now (so the cap does not shrink as they fill it).
pub fn cap_bytes(percent: u32, free_bytes: u64, used_bytes: u64) -> u64 {
    let pct = u64::from(percent.min(MAX_CAP_PERCENT));
    free_bytes.saturating_add(used_bytes) / 100 * pct
}

/// What the eviction looks at: one stored version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    pub file: Id,
    pub bytes: u64,
    pub last_used_at: i64,
}

/// Which versions to remove so that `incoming` more bytes fit under `cap`, oldest use first.
/// `None` when `incoming` alone is larger than the cap (nothing would help).
pub fn plan_eviction(stored: &[Stored], cap: u64, incoming: u64) -> Option<Vec<Id>> {
    if incoming > cap {
        return None;
    }
    let mut used: u64 = stored.iter().map(|s| s.bytes).sum();
    let mut order: Vec<&Stored> = stored.iter().collect();
    order.sort_by_key(|s| (s.last_used_at, s.file));
    let mut out = Vec::new();
    for s in order {
        if used.saturating_add(incoming) <= cap {
            break;
        }
        used = used.saturating_sub(s.bytes);
        out.push(s.file);
    }
    Some(out)
}

/// A path below the ladder folder, from the request's rest: `master.m3u8` or `<h>p/<name>`
/// where `<name>` is `index.m3u8`, `init.mp4` or `NNNNN.m4s`. Anything else is `None`.
pub fn safe_rest(rest: &str) -> Option<PathBuf> {
    let ok_name = |n: &str| {
        n == "index.m3u8"
            || n == "init.mp4"
            || n.strip_suffix(".m4s").is_some_and(|d| {
                !d.is_empty() && d.len() <= 8 && d.bytes().all(|b| b.is_ascii_digit())
            })
    };
    match rest.split_once('/') {
        None if rest == "master.m3u8" => Some(PathBuf::from(rest)),
        Some((lvl, name)) => {
            let h = lvl.strip_suffix('p')?;
            (!h.is_empty()
                && h.len() <= 5
                && h.bytes().all(|b| b.is_ascii_digit())
                && ok_name(name))
            .then(|| PathBuf::from(lvl).join(name))
        }
        None => None,
    }
}

/// Adds `?sig=` to every URI of a playlist (relative URLs do not carry the query of the master).
pub fn rewrite_playlist(text: &str, sig: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.lines() {
        if line.is_empty() {
            out.push('\n');
        } else if let Some(rest) = line.strip_prefix('#') {
            // `#EXT-X-MAP:URI="init.mp4",...`
            match rest.find("URI=\"").map(|i| i + 5) {
                Some(start) => match rest[start..].find('"') {
                    Some(len) => {
                        let (uri, tail) = rest[start..].split_at(len);
                        out.push_str(&format!("#{}{}?sig={sig}{tail}", &rest[..start], uri));
                    }
                    None => out.push_str(line),
                },
                None => out.push_str(line),
            }
            out.push('\n');
        } else {
            out.push_str(&format!("{line}?sig={sig}\n"));
        }
    }
    out
}

/// What the admin page shows.
#[derive(Debug, Clone)]
pub struct OptimizedView {
    pub enabled: bool,
    pub cap_percent: u32,
    pub cap_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: Option<u64>,
    pub slow_users: Vec<Id>,
    /// "Run now" is active until this time (Unix ms), else `None`.
    pub run_now_until: Option<i64>,
    pub versions: Vec<OptimizedVersion>,
}

#[derive(Debug, Clone, Default)]
pub struct OptimizedPatch {
    pub enabled: Option<bool>,
    pub cap_percent: Option<u32>,
    pub slow_users: Option<Vec<Id>>,
}

/// One answer of the serving route.
#[derive(Debug)]
pub struct ServedFile {
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Core {
    /// The catalog of optimized versions. Call right after construction.
    pub fn with_optimized(mut self, repo: Arc<dyn OptimizedRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.optimized = Some(repo);
        }
        self
    }

    fn optimized_repo(&self) -> Result<&Arc<dyn OptimizedRepo>> {
        self.inner.optimized.as_ref().ok_or(EngineError::NotFound)
    }

    /// What the transcoder chose for this machine; `None` without ffmpeg.
    pub fn hw_info(&self) -> Option<engine_ffmpeg::HwInfo> {
        self.inner.transcoder.as_ref().map(|t| t.hw_info())
    }

    /// The HDR to SDR filter for a pre-made copy: the method the hardware report proved for the
    /// chosen device, else the CPU filter of the ffmpeg build; `None` when there is no way at all
    /// (HDR files are then left out of the night job instead of getting a grey picture).
    pub fn optimize_tonemap(&self) -> Option<engine_ffmpeg::ToneMap> {
        let t = self.inner.transcoder.as_ref()?;
        let info = t.hw_info();
        let gpu = info.tonemap().filter(|m| m.fits(info.hw()));
        gpu.or_else(|| t.cpu_filters().pick())
    }

    /// Whether pre-made copies are made and served: off by default, and only while the server may
    /// convert video at all ("Live-Transcoding"): one switch above the other.
    pub fn optimize_on(&self) -> bool {
        let st = self.settings();
        st.get_bool(Key::OptimizeEnabled).unwrap_or(false) && self.transcoding_enabled()
    }

    /// The finished pre-made copy of a file as the API shows it: `(levels, ready_at ms)`. One
    /// database read, no disk access; `None` when optimizing is off or no copy is ready.
    pub fn optimized_info(&self, file: Id) -> Option<(Vec<u32>, i64)> {
        if !self.optimize_on() {
            return None;
        }
        let v = self.inner.optimized.as_ref()?.get(file).ok().flatten()?;
        (v.state == OptimizedState::Ready && !v.levels.is_empty())
            .then_some((v.levels, v.created_at))
    }

    /// Whether this file has a finished ladder on disk.
    pub fn optimized_ready(&self, file: Id) -> bool {
        let (Some(repo), Some(cache)) = (&self.inner.optimized, &self.inner.trickplay_cache) else {
            return false;
        };
        repo.get(file)
            .ok()
            .flatten()
            .is_some_and(|v| v.state == OptimizedState::Ready)
            && version_dir(cache, file).join("master.m3u8").is_file()
    }

    /// The plan serves the ladder instead of the file for a client on a slow line.
    pub fn optimized_for_plan(&self, file: Id, max_kbps: Option<u32>) -> bool {
        max_kbps.is_some_and(|k| k <= LOW_BANDWIDTH_KBPS)
            && self.optimize_on()
            && self.optimized_ready(file)
    }

    /// Keeps what a bandwidth test measured: `bytes` sent in `micros` microseconds. Tests that were
    /// too small to say anything (under 256 KB, or no time) are dropped.
    pub fn bandwidth_record(&self, user: Id, bytes: u64, micros: u64) {
        if bytes < MIN_TEST_BYTES || micros == 0 {
            return;
        }
        let kbps = (bytes.saturating_mul(8_000) / micros).min(u64::from(u32::MAX)) as u32;
        let now = self.now();
        let mut m = self
            .inner
            .bandwidth
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        self.bandwidth_restore(&mut m);
        m.insert(user, (now, kbps));
        // Kept in the settings table so a restart does not forget it (only fresh entries, a few people).
        let text = bandwidth_text(&m, now);
        drop(m);
        let _ = self
            .settings()
            .set_string(Key::OptimizeBandwidth, &text, now);
    }

    /// The speeds kept by [`Self::bandwidth_record`], read back into memory after a restart.
    /// Runs once (the caller holds the map's lock), so an empty map is not read again and again.
    fn bandwidth_restore(&self, m: &mut std::collections::HashMap<Id, (i64, u32)>) {
        if self
            .inner
            .bandwidth_restored
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let text = self
            .settings()
            .get_string(Key::OptimizeBandwidth)
            .unwrap_or_default();
        for (u, v) in parse_bandwidth(&text) {
            m.entry(u).or_insert(v);
        }
    }

    /// The last measured speed of this person in kbit/s, if it is younger than [`SEEN_SLOW_MS`].
    pub fn bandwidth_of(&self, user: Id) -> Option<u32> {
        let now = self.now();
        let mut m = self
            .inner
            .bandwidth
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        self.bandwidth_restore(&mut m);
        m.get(&user)
            .filter(|(at, _)| now - *at <= SEEN_SLOW_MS)
            .map(|(_, k)| *k)
    }

    /// Whether a recent test put this person under 10 Mbit/s (feeds OPT-1's candidate policy).
    pub fn seen_slow(&self, user: Id) -> bool {
        self.bandwidth_of(user)
            .is_some_and(|k| k <= LOW_BANDWIDTH_KBPS)
    }

    /// The Jellyfin path: for a client whose `MaxStreamingBitrate` (bit/s) is below the file's own
    /// rate and under the low-line limit, the signed master of the ready ladder, so the client
    /// plays a pre-made version instead of a live transcode. `None` = no such version.
    pub fn optimized_direct_url(
        &self,
        s: &Session,
        item: Id,
        file: Id,
        max_bps: Option<i64>,
        source_bps: Option<i64>,
    ) -> Option<String> {
        let max = max_bps.filter(|m| *m > 0)?;
        if source_bps.is_some_and(|b| b <= max) {
            return None;
        }
        let kbps = u32::try_from(max / 1000).unwrap_or(u32::MAX);
        if !self.optimized_for_plan(file, Some(kbps)) {
            return None;
        }
        let g = self.prepare_play(s, item, Some(file)).ok()?;
        Some(format!(
            "/swiftly/v1/play/{}/optimized/master.m3u8?sig={}",
            g.session.id, g.sig
        ))
    }

    /// Heights of the finished ladder of this file, best first (empty = none).
    pub fn optimized_levels(&self, file: Id) -> Vec<u32> {
        if !self.optimized_ready(file) {
            return Vec::new();
        }
        self.inner
            .optimized
            .as_ref()
            .and_then(|r| r.get(file).ok().flatten())
            .map(|v| v.levels)
            .unwrap_or_default()
    }

    /// The original file as one more level of the ladder: a copy-remux HLS of the same session,
    /// so the player's own ABR can switch between it and the pre-made levels. Only when the
    /// picture is H.264 (every browser plays it; HEVC is left to the plan's own decision).
    /// The level's URI is signed like the pre-made levels (`/play/{id}/original/...?sig=`), so a
    /// client that holds only the signed master (no cookie, no `api_key`) can play it.
    pub fn original_level_lines(
        &self,
        row: &engine_domain::ItemRow,
        session: &crate::plan::PlaySession,
        sig: &str,
    ) -> Option<String> {
        let src = self.pick_source(row, Some(session.file)).ok()?;
        let info = src.info.as_ref()?;
        let video = info
            .streams
            .iter()
            .find(|s| s.kind == Some(engine_domain::StreamKind::Video))?;
        if video.codec.as_deref() != Some("h264") || video.bit_depth.unwrap_or(8) > 8 {
            return None;
        }
        let bps = info
            .bitrate
            .filter(|b| *b > 0)
            .or_else(|| {
                let secs = info.duration_ms.filter(|d| *d > 0)? / 1000;
                i64::try_from(src.file.size)
                    .ok()?
                    .checked_mul(8)?
                    .checked_div(secs.max(1))
            })
            .unwrap_or(8_000_000);
        // The copy-remux of `original_signed`: H.264 copied, audio converted to AAC.
        let attrs = crate::transcode::plan_attrs(
            Some(info),
            &engine_ffmpeg::argv::VideoMode::Copy { hevc: false },
            &engine_ffmpeg::argv::AudioMode::Aac {
                channels: 2,
                bitrate: 192_000,
                max_rate: None,
            },
            None,
            false,
        )
        .suffix();
        Some(format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={bps},AVERAGE-BANDWIDTH={bps}{attrs}\n/swiftly/v1/play/{}/original/main.m3u8?sig={sig}\n",
            session.id
        ))
    }

    /// The signed session behind the original level: who plays, which item, and the copy-remux
    /// request (H.264 copy, AAC) that every playlist and segment of this level uses.
    pub fn original_signed(
        &self,
        play_session_id: &str,
        sig: &str,
    ) -> Result<(Session, Id, crate::transcode::TranscodeReq)> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let req = crate::transcode::TranscodeReq {
            media_source: Some(session.file),
            play_session: session.id.clone(),
            video: Some(crate::transcode::Vid::Copy),
            audio: Some(crate::transcode::Aud::Aac),
            audio_index: None,
            max_bitrate: None,
            max_height: None,
            max_channels: None,
            audio_bitrate: None,
            max_sample_rate: None,
            subtitle_index: None,
            burn_text: false,
            start_ms: None,
            level: Some(0),
        };
        Ok((s, session.item, req))
    }

    /// The signed session behind a live transcode: the plan's `method: transcode` URL. H.264 and
    /// AAC, capped by what the plan asked for. The caps are bounded here, whatever the query says.
    pub fn transcode_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        p: &TranscodeParams,
    ) -> Result<(Session, Id, crate::transcode::TranscodeReq)> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        // The number itself names the quality: an address without one is the same as that of the usual rate.
        let level = p
            .max_kbps
            .filter(|k| (100..=200_000).contains(k))
            .unwrap_or(crate::transcode::DEFAULT_VIDEO_BITRATE as u32 / 1000);
        let req = crate::transcode::TranscodeReq {
            media_source: Some(session.file),
            play_session: session.id.clone(),
            video: Some(crate::transcode::Vid::H264),
            audio: Some(crate::transcode::Aud::Aac),
            audio_index: p.audio_index,
            max_bitrate: Some(level * 1000),
            max_height: p.max_height.filter(|h| (120..=4320).contains(h)),
            max_channels: None,
            audio_bitrate: None,
            max_sample_rate: None,
            subtitle_index: p.subtitle_index,
            burn_text: p.burn,
            start_ms: p.start_ms,
            level: Some(level),
        };
        Ok((s, session.item, req))
    }

    /// `master.m3u8` of the live transcode: the qualities below `p.max_kbps` a player may move between while it
    /// plays, one address each. All belong to this play session, and only the one whose parts are fetched runs.
    pub fn transcode_master_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        p: &TranscodeParams,
    ) -> Result<String> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        if !s.user.policy.enable_transcoding {
            return Err(EngineError::Forbidden);
        }
        let row = self.visible_film(&s, session.item)?;
        let src = self.pick_source(&row, Some(session.file))?;
        let info = src.info.as_ref();
        let video = info.and_then(|i| {
            i.streams
                .iter()
                .find(|s| s.kind == Some(engine_domain::StreamKind::Video))
        });
        let rate = crate::conditions::rate_of(&src)
            .and_then(crate::conditions::Rate::bps)
            .and_then(|b| u32::try_from(b / 1000).ok())
            .filter(|k| *k > 0);
        let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        for kbps in live_steps(p.max_kbps, rate) {
            let height = video
                .map(|v| v.upright())
                .and_then(|(w, h)| crate::fit::height_for(kbps * 1000, w, h, p.max_height));
            let attrs = crate::transcode::plan_attrs(
                info,
                &engine_ffmpeg::argv::VideoMode::H264 {
                    max_bitrate: kbps * 1000,
                    max_height: height.or(p.max_height),
                },
                &engine_ffmpeg::argv::AudioMode::Aac {
                    channels: 2,
                    bitrate: 192_000,
                    max_rate: None,
                },
                p.audio_index,
                false,
            )
            .suffix();
            let one = TranscodeParams {
                max_kbps: Some(kbps),
                ..p.clone()
            };
            let bps = u64::from(kbps) * 1000;
            out.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={bps},AVERAGE-BANDWIDTH={bps}{attrs}\nmain.m3u8{}\n",
                one.suffix(sig)
            ));
        }
        Ok(out)
    }

    /// `main.m3u8` of the live transcode; every child URI carries the same query.
    pub fn transcode_playlist_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        p: &TranscodeParams,
    ) -> Result<String> {
        let (s, item, req) = self.transcode_signed(play_session_id, sig, p)?;
        let info = self.transcode_open(&s, item, &req)?;
        Ok(engine_ffmpeg::playlist(
            &info.plan,
            "hls1/main/",
            &p.suffix(sig),
        ))
    }

    /// `main.m3u8` of the original level; every child URI carries `?sig=`.
    pub fn original_playlist_signed(&self, play_session_id: &str, sig: &str) -> Result<String> {
        let (s, item, req) = self.original_signed(play_session_id, sig)?;
        let info = self.transcode_open(&s, item, &req)?;
        Ok(engine_ffmpeg::playlist(
            &info.plan,
            "hls1/main/",
            &format!("?sig={sig}"),
        ))
    }

    pub fn slow_users(&self) -> Vec<Id> {
        self.settings()
            .get_string(Key::OptimizeSlowUsers)
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| p.trim().parse().ok())
            .collect()
    }

    pub fn optimized_view(&self, s: &Session) -> Result<OptimizedView> {
        self.require_admin(s)?;
        let st = self.settings();
        let versions = self.optimized_repo()?.list()?;
        // Offline audio copies (MU-7) share the cap and count here too.
        let used: u64 = versions
            .iter()
            .filter(|v| v.state == OptimizedState::Ready)
            .map(|v| v.bytes)
            .sum::<u64>()
            .saturating_add(
                self.inner
                    .trickplay_cache
                    .as_deref()
                    .map_or(0, crate::audio_copy::used_bytes),
            );
        let free = self
            .inner
            .trickplay_cache
            .as_deref()
            .and_then(engine_ffmpeg::proc::free_bytes);
        let percent = st.get_u32(Key::OptimizeCapPercent)?;
        let until = st
            .get_string(Key::OptimizeRunNowAt)?
            .parse::<i64>()
            .ok()
            .map(|t| t + RUN_NOW_MS)
            .filter(|t| *t > self.now());
        Ok(OptimizedView {
            enabled: st.get_bool(Key::OptimizeEnabled)?,
            cap_percent: percent,
            cap_bytes: cap_bytes(percent, free.unwrap_or(0), used),
            used_bytes: used,
            free_bytes: free,
            slow_users: self.slow_users(),
            run_now_until: until,
            versions,
        })
    }

    pub fn optimized_patch(&self, s: &Session, p: OptimizedPatch) -> Result<OptimizedView> {
        self.require_admin(s)?;
        let change = p.clone();
        let st = self.settings();
        let now = self.now();
        if p.cap_percent
            .is_some_and(|c| !(1..=MAX_CAP_PERCENT).contains(&c))
        {
            return Err(EngineError::invalid("capPercent", "between 1 and 90"));
        }
        if let Some(v) = p.cap_percent {
            st.set_u32(Key::OptimizeCapPercent, v, now)?;
        }
        if let Some(v) = p.enabled {
            st.set_bool(Key::OptimizeEnabled, v, now)?;
        }
        if let Some(users) = p.slow_users {
            let known = self.r().users.list()?;
            if let Some(bad) = users.iter().find(|u| !known.iter().any(|k| k.id == **u)) {
                return Err(EngineError::invalid(
                    "slowUsers",
                    format!("unknown user {bad}"),
                ));
            }
            let text = users
                .iter()
                .map(Id::to_string)
                .collect::<Vec<_>>()
                .join(",");
            st.set_string(Key::OptimizeSlowUsers, &text, now)?;
        }
        self.audit(s, "optimized", &change);
        self.optimized_view(s)
    }

    /// Removes one version: the row and the files. Playing sessions of it end with 404 at the next segment.
    pub fn optimized_delete(&self, s: &Session, file: Id) -> Result<()> {
        self.require_admin(s)?;
        let repo = self.optimized_repo()?;
        if repo.get(file)?.is_none() {
            return Err(EngineError::NotFound);
        }
        if let Some(cache) = &self.inner.trickplay_cache {
            let dir = version_dir(cache, file);
            // The folder name is a file id we built ourselves, below `<cache>/optimized`.
            if dir.starts_with(cache.join("optimized")) && dir != cache.join("optimized") {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        repo.delete(file)
    }

    /// Lets the job work outside the night window for [`RUN_NOW_MS`] (it still pauses while anyone plays).
    pub fn optimized_run_now(&self, s: &Session) -> Result<()> {
        self.require_admin(s)?;
        self.optimized_repo()?;
        self.settings()
            .set_string(Key::OptimizeRunNowAt, &self.now().to_string(), self.now())
    }

    /// `GET /play/{id}/optimized/{rest}?sig=`: one file of the ladder of the session's own file.
    pub fn optimized_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        rest: &str,
    ) -> Result<ServedFile> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let row = self.visible_row(&s, session.item)?;
        let rel = safe_rest(rest).ok_or(EngineError::NotFound)?;
        let cache = self
            .inner
            .trickplay_cache
            .as_ref()
            .ok_or(EngineError::NotFound)?;
        let repo = self.optimized_repo()?;
        let v = repo.get(session.file)?.ok_or(EngineError::NotFound)?;
        if v.state != OptimizedState::Ready {
            return Err(EngineError::NotFound);
        }
        let path = version_dir(cache, session.file).join(&rel);
        let body = std::fs::read(&path).map_err(|_| EngineError::NotFound)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if rest == "master.m3u8" {
            let _ = repo.mark_used(session.file, self.now());
        }
        Ok(match ext {
            "m3u8" => {
                let mut text = rewrite_playlist(&String::from_utf8_lossy(&body), sig);
                if rest == "master.m3u8"
                    && let Some(extra) = self.original_level_lines(&row, &session, sig)
                {
                    text = align_level_attrs(&text, &extra);
                    text.push_str(&extra);
                }
                ServedFile {
                    content_type: "application/vnd.apple.mpegurl",
                    body: text.into_bytes(),
                }
            }
            "mp4" => ServedFile {
                content_type: "video/mp4",
                body,
            },
            _ => {
                // The level before may still be converting: it is not needed beside a copy that lies here.
                if let Some(t) = self.inner.transcoder.as_ref() {
                    t.end_if_quiet(&session.user.to_string(), &session.id);
                }
                ServedFile {
                    content_type: "video/iso.segment",
                    body,
                }
            }
        })
    }
}

/// Gives the pre-made levels the original level's `FRAME-RATE` and `VIDEO-RANGE` where they lack them.
/// They are encoded from the same SDR H.264 source at its frame rate; without these attributes hls.js
/// sorts equal heights by frame rate and put the 8.9 Mbit level below the original, so its emergency
/// step-down never saw the lowest level (A3 review, G9 drop cell).
fn align_level_attrs(master: &str, original: &str) -> String {
    let attr = |key: &str| {
        original
            .lines()
            .find(|l| l.starts_with("#EXT-X-STREAM-INF:"))?
            .split(',')
            .find_map(|a| a.strip_prefix(key))
            .map(str::to_owned)
    };
    let add: Vec<(&str, String)> = [
        ("FRAME-RATE=", attr("FRAME-RATE=")),
        ("VIDEO-RANGE=", attr("VIDEO-RANGE=")),
    ]
    .into_iter()
    .filter_map(|(k, v)| Some((k, v?)))
    .collect();
    let mut out = String::with_capacity(master.len() + 64);
    for line in master.lines() {
        out.push_str(line);
        if line.starts_with("#EXT-X-STREAM-INF:") {
            for (k, v) in &add {
                if !line.contains(k) {
                    out.push(',');
                    out.push_str(k);
                    out.push_str(v);
                }
            }
        }
        out.push('\n');
    }
    out
}

/// The qualities of a live transcode in kbit/s, best first: the one asked for, and every step below it. `rate` is what the
/// file itself needs: a step above it only makes the picture bigger in bytes, so the best one stays near it.
fn live_steps(asked: Option<u32>, rate: Option<u32>) -> Vec<u32> {
    const STEPS: [u32; 6] = [40_000, 20_000, 8_000, 4_000, 2_000, 1_000];
    // H.264 needs about half as much again as the newer codecs for the same picture.
    let enough = rate.map_or(u32::MAX, |r| (r + r / 2).max(1_000));
    let top = asked.unwrap_or(8_000).clamp(100, 200_000).min(enough);
    let mut v = vec![top];
    // Two steps that are nearly the same would only make a player change without a gain.
    v.extend(STEPS.into_iter().filter(|s| s * 5 <= top * 4));
    v
}

/// The settings text of the measured speeds: `user:unixms:kbps`, fresh entries only.
fn bandwidth_text(m: &std::collections::HashMap<Id, (i64, u32)>, now: i64) -> String {
    let mut v: Vec<_> = m
        .iter()
        .filter(|(_, (at, _))| now - *at <= SEEN_SLOW_MS)
        .map(|(u, (at, k))| format!("{u}:{at}:{k}"))
        .collect();
    v.sort();
    v.join(",")
}

fn parse_bandwidth(text: &str) -> Vec<(Id, (i64, u32))> {
    text.split(',')
        .filter_map(|part| {
            let mut f = part.split(':');
            let u = f.next()?.parse::<Id>().ok()?;
            let at = f.next()?.parse::<i64>().ok()?;
            let k = f.next()?.parse::<u32>().ok()?;
            Some((u, (at, k)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_of_a_live_transcode_start_near_the_film() {
        // Asked for 20 Mbit/s of an 11 Mbit/s film.
        assert_eq!(
            live_steps(Some(20_000), Some(11_000)),
            [16_500, 8000, 4000, 2000, 1000]
        );
        // A slow line: the step asked for is the best one.
        assert_eq!(
            live_steps(Some(5000), Some(25_000)),
            [5000, 4000, 2000, 1000]
        );
        assert_eq!(live_steps(Some(4500), None), [4500, 2000, 1000]);
        assert_eq!(live_steps(None, None), [8000, 4000, 2000, 1000]);
        assert_eq!(live_steps(Some(0), Some(0)), [100]);
    }

    #[test]
    fn measured_speed_text_round_trips_and_drops_old_entries() {
        let mut m = std::collections::HashMap::new();
        m.insert(Id::from_bytes([1; 16]), (1_000, 4_200u32));
        m.insert(Id::from_bytes([2; 16]), (1_000 - SEEN_SLOW_MS - 1, 9u32));
        let t = bandwidth_text(&m, 1_000);
        assert_eq!(
            parse_bandwidth(&t),
            vec![(Id::from_bytes([1; 16]), (1_000, 4_200))]
        );
        assert!(parse_bandwidth("junk,::,a:b:c").is_empty());
    }

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    fn st(n: u8, bytes: u64, used: i64) -> Stored {
        Stored {
            file: id(n),
            bytes,
            last_used_at: used,
        }
    }

    #[test]
    fn the_cap_is_a_share_of_free_plus_used() {
        assert_eq!(cap_bytes(10, 900, 100), 100);
        assert_eq!(cap_bytes(10, 1_000_000_000_000, 0), 100_000_000_000);
        // Never above the maximum share, whatever was stored.
        assert_eq!(cap_bytes(500, 1000, 0), 900);
    }

    #[test]
    fn the_oldest_use_goes_first_until_the_new_one_fits() {
        let s = [st(1, 40, 300), st(2, 40, 100), st(3, 40, 200)];
        assert_eq!(plan_eviction(&s, 150, 20), Some(vec![]), "120 + 20 fits");
        assert_eq!(plan_eviction(&s, 150, 50), Some(vec![id(2)]));
        assert_eq!(plan_eviction(&s, 150, 80), Some(vec![id(2), id(3)]));
        assert_eq!(plan_eviction(&s, 150, 150), Some(vec![id(2), id(3), id(1)]));
        assert_eq!(plan_eviction(&s, 150, 151), None, "larger than the cap");
        assert_eq!(plan_eviction(&[], 100, 100), Some(vec![]));
    }

    #[test]
    fn only_the_ladder_shapes_pass() {
        assert!(safe_rest("master.m3u8").is_some());
        assert_eq!(
            safe_rest("720p/00012.m4s"),
            Some(PathBuf::from("720p/00012.m4s"))
        );
        assert!(safe_rest("1080p/index.m3u8").is_some());
        assert!(safe_rest("720p/init.mp4").is_some());
        for bad in [
            "",
            "../master.m3u8",
            "720p/../../x",
            "720p/a.m4s",
            "720p/",
            "p/index.m3u8",
            "/etc/passwd",
            "720p/00001.m4s/x",
            "720p\\init.mp4",
            "master.m3u8/",
            "7 20p/init.mp4",
            "720p/123456789.m4s",
            "720/init.mp4",
        ] {
            assert!(safe_rest(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn pre_made_levels_get_the_original_frame_rate_and_range() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9000000,RESOLUTION=1920x1080\n1080p/index.m3u8?sig=ab\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,FRAME-RATE=25.000\n720p/index.m3u8?sig=ab\n";
        let o = "#EXT-X-STREAM-INF:BANDWIDTH=5200000,AVERAGE-BANDWIDTH=5200000,RESOLUTION=1920x1080,FRAME-RATE=23.976,VIDEO-RANGE=SDR\n/swiftly/v1/play/s/original/main.m3u8?sig=ab\n";
        assert_eq!(
            align_level_attrs(m, o),
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9000000,RESOLUTION=1920x1080,FRAME-RATE=23.976,VIDEO-RANGE=SDR\n1080p/index.m3u8?sig=ab\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,FRAME-RATE=25.000,VIDEO-RANGE=SDR\n720p/index.m3u8?sig=ab\n"
        );
        // An original line without the attributes changes nothing.
        assert_eq!(
            align_level_attrs(m, "#EXT-X-STREAM-INF:BANDWIDTH=1\nx\n"),
            m
        );
    }

    #[test]
    fn playlists_get_the_signature_on_every_uri() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n720p/index.m3u8\n";
        assert_eq!(
            rewrite_playlist(m, "ab"),
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n720p/index.m3u8?sig=ab\n"
        );
        let v = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.000,\n00000.m4s\n#EXT-X-ENDLIST\n";
        assert_eq!(
            rewrite_playlist(v, "ab"),
            "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?sig=ab\"\n#EXTINF:2.000,\n00000.m4s?sig=ab\n#EXT-X-ENDLIST\n"
        );
    }
}

/// What a plan's transcode URL carries besides the signature (all optional, all bounded).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscodeParams {
    pub max_kbps: Option<u32>,
    pub max_height: Option<u32>,
    pub audio_index: Option<i32>,
    pub subtitle_index: Option<i32>,
    /// Burn the chosen text subtitle into the picture (bitmap tracks are always burned in).
    pub burn: bool,
    /// Where the player will begin: ffmpeg starts there with the playlist, before the first part is asked for.
    pub start_ms: Option<u32>,
}

impl TranscodeParams {
    /// The query for the plan URL and every child URI: numbers only, never free text.
    pub fn suffix(&self, sig: &str) -> String {
        let mut q = String::from("?sig=");
        q.push_str(sig);
        for (k, v) in [
            ("maxKbps", self.max_kbps.map(i64::from)),
            ("maxHeight", self.max_height.map(i64::from)),
            ("audio", self.audio_index.map(i64::from)),
            ("sub", self.subtitle_index.map(i64::from)),
            ("startMs", self.start_ms.map(i64::from)),
        ] {
            if let Some(v) = v {
                q.push_str(&["&", k, "=", &v.to_string()].concat());
            }
        }
        if self.burn {
            q.push_str("&burn=1");
        }
        q
    }
}
