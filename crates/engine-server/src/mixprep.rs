//! "Für dich" in the night: today's mixes and this week's picks are made for everybody who may
//! play music while the night window is open (or "Jetzt starten" was pressed), so the first open
//! of the day reads them instead of scanning the library. The on-demand path in the core stays
//! as the fallback and gives the same result (same plan, same seed per person and day or week).
//! One thread at the lowest priority; nothing runs while anyone plays.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine_core::Core;

use crate::gate::{Gate, Permit};
use crate::tasks::TaskBoard;

/// The job-board key.
pub const KEY: &str = "music-mixes";
/// How often the worker looks at the window; an open window runs it again every pass, which is a
/// cheap read for people whose mixes stand (the UTC day may turn inside a window).
const TICK: Duration = Duration::from_secs(60);
const FIRST_DELAY: Duration = Duration::from_secs(60);

/// Stops the worker when dropped.
pub struct MixPrep {
    stop: Arc<AtomicBool>,
}

impl Drop for MixPrep {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn start(core: Core, gate: Arc<Gate>, board: TaskBoard) -> MixPrep {
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    let spawned = std::thread::Builder::new()
        .name("music-mixes".into())
        .spawn(move || {
            crate::gate::lower_priority();
            sleep(&s, FIRST_DELAY);
            while !s.load(Ordering::SeqCst) {
                if gate.permit() == Permit::Any {
                    run_once(&core, &board);
                }
                sleep(&s, TICK);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "music mixes job can not start");
    }
    MixPrep { stop }
}

fn sleep(stop: &AtomicBool, d: Duration) {
    let end = std::time::Instant::now() + d;
    while !stop.load(Ordering::SeqCst) && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// One pass: records a run on the board only when somebody's mixes had to be made.
pub fn run_once(core: &Core, board: &TaskBoard) -> (usize, usize) {
    if !core.music_mixes_pending() {
        return (0, 0);
    }
    let Some(guard) = board.begin(KEY) else {
        return (0, 0);
    };
    let (made, failed) = core.prepare_music_mixes();
    if failed > 0 {
        guard.finish(Err(format!("{failed} Mixe konnten nicht gemacht werden")));
    } else {
        guard.finish(Ok(()));
    }
    (made, failed)
}
