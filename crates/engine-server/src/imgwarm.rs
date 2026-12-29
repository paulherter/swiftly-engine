//! Image warm-up: after a library scan (and when pictures were added later) the sizes the web
//! asks for are rendered into the image cache in the background, so the first visit of a series
//! page reads files instead of decoding posters, backdrops and stills.
//!
//! Rules: one picture at a time on a thread of its own at the lowest priority; paused while anyone
//! plays (the gate's "quiet for two minutes" rule); already cached sizes are skipped; requests
//! never wait for it (they render their own size when it is not there yet).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::gate::Gate;

/// Even without a signal the plan is looked at this often (metadata adds pictures later).
const RECHECK: Duration = Duration::from_secs(15 * 60);
/// A burst of signals (a scan adds many titles) becomes one pass after this quiet time.
const DEBOUNCE: Duration = Duration::from_secs(20);
/// How often a paused run looks at playback again.
const PAUSE_POLL: Duration = Duration::from_secs(5);

pub fn channel() -> (Sender<()>, Receiver<()>) {
    std::sync::mpsc::channel()
}

/// Starts the warm-up thread. It ends when every sender is gone (the app is dropped).
pub fn start(
    core: engine_core::Core,
    gate: Arc<Gate>,
    scan_done: Arc<AtomicBool>,
    wake: Receiver<()>,
) {
    let Some(svc) = core.image_service().cloned() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("image-warm".into())
        .spawn(move || {
            crate::gate::lower_priority();
            // (files, widths) of the last finished pass: an unchanged plan is not walked again.
            let mut last: Option<(usize, usize)> = None;
            loop {
                match wake.recv_timeout(RECHECK) {
                    Ok(()) => {
                        // Collect the rest of the burst.
                        loop {
                            match wake.recv_timeout(DEBOUNCE) {
                                Ok(()) => {}
                                Err(RecvTimeoutError::Timeout) => break,
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        last = None;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                // Nothing before the first full scan has finished (it lists what exists).
                if !scan_done.load(Ordering::SeqCst) {
                    continue;
                }
                let targets = match core.image_warm_targets() {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::warn!(error = %e, "image warm-up: could not list pictures");
                        continue;
                    }
                };
                let shape = (targets.len(), targets.iter().map(|t| t.widths.len()).sum());
                if last == Some(shape) {
                    continue;
                }
                let started = Instant::now();
                let g = Arc::clone(&gate);
                let rep = svc.warm(&targets, &move || {
                    // Paused while anyone plays; carries on after two quiet minutes.
                    while g.refresh() {
                        std::thread::sleep(PAUSE_POLL);
                    }
                    true
                });
                tracing::info!(
                    files = targets.len(),
                    made = rep.made,
                    cached = rep.cached,
                    failed = rep.failed,
                    seconds = started.elapsed().as_secs(),
                    "image warm-up finished"
                );
                last = Some(shape);
            }
        });
}
