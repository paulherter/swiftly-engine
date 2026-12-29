//! Loudness night job (on by default): tracks whose tags carry no ReplayGain get one
//! measured with ffmpeg (EBU R128 integrated loudness). The result is stored as LUFS and read as
//! the same track gain (dB relative to -18 LUFS) as a ReplayGain tag, so Jellyfin's
//! `NormalizationGain` and Subsonic's `replayGain` use it.

use crate::{Id, Result};

/// The loudness every gain aims at (the reference of the ReplayGain values in the DTOs).
pub const TARGET_LUFS: f64 = -18.0;
/// A failed measurement is tried again after this long.
pub const RETRY_MS: i64 = 7 * 24 * 3600 * 1000;

/// Track gain in dB for a measured loudness; `None` for silence or garbage (ebur128 reports -70
/// or -inf for a silent file). Capped like the tag gains (60 dB is already refused there).
pub fn gain_db(lufs: f64) -> Option<f64> {
    (lufs.is_finite() && lufs > -60.0 && lufs < 0.0)
        .then(|| (TARGET_LUFS - lufs).clamp(-30.0, 30.0))
}

pub trait LoudnessRepo: Send + Sync {
    /// Track files with no tag gain and no measurement (or a failed one older than
    /// [`RETRY_MS`]), at most `limit`.
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<Id>>;
    /// Stores a measurement; `None` marks a failed one.
    fn save(&self, file_id: Id, lufs: Option<f64>, now: i64) -> Result<()>;
    /// (measured, still waiting).
    fn counts(&self, now: i64) -> Result<(u32, u32)>;
}

/// One pass of the job over at most `limit` files. Without the switch nothing is read and
/// nothing measured. `measure` returns the integrated LUFS of the file, `None` when it fails;
/// `go` is asked before every file (still on, night window, nobody plays, not shutting down) and again
/// after a failed one, so an aborted run is not stored as failed.
pub fn run_batch(
    repo: &dyn LoudnessRepo,
    enabled: bool,
    now: i64,
    limit: u32,
    go: &dyn Fn() -> bool,
    measure: &mut dyn FnMut(Id) -> Option<f64>,
) -> Result<u32> {
    if !enabled {
        return Ok(0);
    }
    let mut done = 0;
    for f in repo.todo(now, limit)? {
        if !go() {
            break;
        }
        let lufs = measure(f);
        // A run cut short by shutdown or playback is not a failed file: leave it for next time
        // instead of parking it for RETRY_MS.
        if lufs.is_none() && !go() {
            break;
        }
        repo.save(f, lufs, now)?;
        done += 1;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::Mutex;

    #[test]
    fn gain_aims_at_minus_18_lufs() {
        assert_eq!(gain_db(-18.0), Some(0.0));
        assert_eq!(gain_db(-24.0), Some(6.0));
        assert_eq!(gain_db(-10.0), Some(-8.0));
        assert_eq!(gain_db(-70.0), None);
        assert_eq!(gain_db(f64::NEG_INFINITY), None);
        assert_eq!(gain_db(f64::NAN), None);
        assert_eq!(gain_db(-55.0), Some(30.0));
    }

    struct Fake(Mutex<Vec<(Id, Option<f64>)>>);
    impl LoudnessRepo for Fake {
        fn todo(&self, _: i64, _: u32) -> Result<Vec<Id>> {
            Ok(vec![Id::from_bytes([1; 16]), Id::from_bytes([2; 16])])
        }
        fn save(&self, f: Id, l: Option<f64>, _: i64) -> Result<()> {
            self.0.lock().unwrap().push((f, l));
            Ok(())
        }
        fn counts(&self, _: i64) -> Result<(u32, u32)> {
            Ok((0, 0))
        }
    }

    #[test]
    fn with_the_switch_off_nothing_is_measured() {
        let repo = Fake(Mutex::new(Vec::new()));
        let n = run_batch(&repo, false, 1, 10, &|| true, &mut |_| panic!("measured")).unwrap();
        assert_eq!(n, 0);
        assert!(repo.0.lock().unwrap().is_empty());
    }

    #[test]
    fn with_the_switch_on_one_file_at_a_time_until_the_window_closes() {
        let repo = Fake(Mutex::new(Vec::new()));
        let asked = RefCell::new(0);
        let go = || {
            *asked.borrow_mut() += 1;
            *asked.borrow() <= 1
        };
        let n = run_batch(&repo, true, 1, 10, &go, &mut |_| Some(-20.0)).unwrap();
        assert_eq!(n, 1, "the second file waits for the next window");
        assert_eq!(repo.0.lock().unwrap().len(), 1);
        let n = run_batch(&repo, true, 1, 10, &|| true, &mut |_| None).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            repo.0.lock().unwrap()[1].1,
            None,
            "a failure is saved as failed"
        );
    }

    #[test]
    fn a_run_cut_short_by_shutdown_is_not_saved_as_failed() {
        let repo = Fake(Mutex::new(Vec::new()));
        let asked = RefCell::new(0);
        let go = || {
            *asked.borrow_mut() += 1;
            *asked.borrow() <= 1
        };
        let n = run_batch(&repo, true, 1, 10, &go, &mut |_| None).unwrap();
        assert_eq!(n, 0);
        assert!(repo.0.lock().unwrap().is_empty(), "the file stays due");
    }
}
