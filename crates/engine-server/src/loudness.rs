//! Loudness night job: measures tracks whose tags carry no ReplayGain, so `gainDb`, Jellyfin's
//! `NormalizationGain` and Subsonic's `replayGain` have a value for them. On until the admin setting
//! `music.loudness` says otherwise; it brings nothing from outside, so it runs without
//! `SWIFTLY_MUSIC` too. Made for a small box: one file at a time at the lowest CPU and IO priority,
//! a rest as long as the work after each, only inside the night window (the gate's `Permit::Any`),
//! not while other programs keep the machine busy, and paused while anyone plays. The first pass
//! decodes every such track once, over as many nights as it takes.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_core::settings::{Key, Settings};
use engine_db::Store;
use engine_domain::loudness::run_batch;

use crate::gate::{Gate, Permit};

/// Finding out what waits reads the whole list of tracks, so not after every few files.
const BATCH: u32 = 200;
/// Until the next look at the clock and the players.
const IDLE: Duration = Duration::from_secs(60);
/// Until the next look for new tracks, once every track has its value.
const ALL_DONE: Duration = Duration::from_secs(30 * 60);
/// The longest rest after a file.
const REST_MAX: Duration = Duration::from_secs(30);

/// Stops the worker when dropped.
pub struct LoudnessJob {
    stop: Arc<AtomicBool>,
}

impl Drop for LoudnessJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn start(store: Store, ffmpeg: PathBuf, gate: Arc<Gate>) -> LoudnessJob {
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    let low_io = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ionice").is_file()));
    let spawned = std::thread::Builder::new()
        .name("music-loudness".into())
        .spawn(move || {
            #[cfg(unix)]
            let _ = rustix::process::nice(19);
            let settings = Settings::new(Arc::new(store.clone()));
            sleep(&s, Duration::from_secs(90));
            while !s.load(Ordering::SeqCst) {
                let go = || {
                    !s.load(Ordering::SeqCst)
                        && gate.permit() == Permit::Any
                        && !gate.is_busy()
                        && settings.get_bool(Key::MusicLoudness).unwrap_or(false)
                };
                let pause = gate.run_flag();
                if !go() {
                    sleep(&s, IDLE);
                    continue;
                }
                let done = run_batch(&store, true, now_ms(), BATCH, &go, &mut |file| {
                    let path = crate::acoustid::file_path(&store, file).ok()?;
                    let begun = Instant::now();
                    let lufs = engine_ffmpeg::loudness::measure(&ffmpeg, low_io, &path, &s, &pause);
                    gate.note_disk_used();
                    sleep(&s, begun.elapsed().min(REST_MAX));
                    lufs
                });
                match done {
                    Ok(0) if go() => sleep(&s, ALL_DONE),
                    Ok(0) => sleep(&s, IDLE),
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "loudness job: a batch failed");
                        sleep(&s, IDLE);
                    }
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "loudness job can not start");
    }
    LoudnessJob { stop }
}

fn sleep(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}
