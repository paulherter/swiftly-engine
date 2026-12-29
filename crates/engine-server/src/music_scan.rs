//! `startScan` of the music apps: scans the music libraries in the background and knows whether
//! any scan runs, so the app can wait for its end.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use engine_domain::Id;

use crate::scanner::LibraryScanner;
use crate::tasks::TaskBoard;

pub struct MusicScans {
    scanner: Arc<dyn LibraryScanner>,
    board: TaskBoard,
    /// Ours, from the call on: the task list hears of a scan only once it has begun.
    mine: Arc<AtomicBool>,
}

impl MusicScans {
    pub fn new(scanner: Arc<dyn LibraryScanner>, board: TaskBoard) -> Self {
        MusicScans {
            scanner,
            board,
            mine: Arc::default(),
        }
    }
}

/// Clears the flag also when a scan panics.
struct Clear(Arc<AtomicBool>);

impl Drop for Clear {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl engine_api_opensubsonic::MusicScan for MusicScans {
    fn start(&self, libraries: Vec<Id>) {
        if self.mine.swap(true, Ordering::SeqCst) {
            return;
        }
        let clear = Clear(Arc::clone(&self.mine));
        let scanner = Arc::clone(&self.scanner);
        let spawned = std::thread::Builder::new()
            .name("scan-music".into())
            .spawn(move || {
                let _clear = clear;
                for id in libraries {
                    scanner.scan_library(id);
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "the music scan could not start");
        }
    }

    fn running(&self) -> bool {
        self.mine.load(Ordering::SeqCst) || self.board.is_running("scan")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use engine_api_opensubsonic::MusicScan;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Every scan waits until the test lets it go.
    struct Held(Mutex<Vec<Id>>, Mutex<mpsc::Receiver<()>>);

    impl LibraryScanner for Held {
        fn scan_all(&self) {}
        fn scan_library(&self, id: Id) {
            self.1.lock().unwrap().recv().unwrap();
            self.0.lock().unwrap().push(id);
        }
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    #[test]
    fn it_runs_until_the_last_library_is_done_and_never_twice_at_once() {
        let (go, wait) = mpsc::channel();
        let held = Arc::new(Held(Mutex::default(), Mutex::new(wait)));
        let scans = MusicScans::new(
            Arc::clone(&held) as Arc<dyn LibraryScanner>,
            TaskBoard::new(Arc::new(crate::clock::SystemClock), None),
        );
        let (a, b) = (Id::from_bytes([1; 16]), Id::from_bytes([2; 16]));
        assert!(!scans.running());
        scans.start(vec![a, b]);
        assert!(scans.running(), "at once, before the first folder is read");
        scans.start(vec![a]);
        go.send(()).unwrap();
        while held.0.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(scans.running(), "one library is still waiting");
        go.send(()).unwrap();
        for _ in 0..2000 {
            if !scans.running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!scans.running());
        assert_eq!(*held.0.lock().unwrap(), [a, b]);
    }
}
