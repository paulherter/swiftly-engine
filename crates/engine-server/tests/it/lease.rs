//! A running media job keeps its lease: throttled jobs outlive LEASE_MS and must not be queued
//! again while they still run (a 4K optimize was claimed 6 times).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_db::{DbOptions, Store};
use engine_domain::{JobKind, JobRepo, JobSpec, JobState};
use engine_server::mediajobs::hold_lease;

use super::livetv::now_ms;

#[test]
fn a_running_job_renews_its_lease_and_is_not_queued_again() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    JobRepo::enqueue(&store, JobSpec::new(JobKind::Optimize, "k"), now_ms()).unwrap();
    // A lease that has already run out by the time anybody looks.
    let job = JobRepo::claim(&store, JobKind::Optimize, now_ms(), 1)
        .unwrap()
        .unwrap();
    let first = job.leased_until.unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| hold_lease(&store, job.id, &done, Duration::from_millis(100)));
        let end = Instant::now() + Duration::from_secs(10);
        while JobRepo::get(&store, job.id).unwrap().unwrap().leased_until == Some(first) {
            assert!(Instant::now() < end, "lease was never renewed");
            std::thread::yield_now();
        }
        assert_eq!(JobRepo::requeue_expired(&store, now_ms()).unwrap(), 0);
        done.store(true, Ordering::SeqCst);
    });
    let row = JobRepo::get(&store, job.id).unwrap().unwrap();
    assert_eq!(row.state, JobState::Running);
    assert!(row.leased_until.unwrap() > now_ms());
}

#[test]
fn at_start_a_job_cut_off_by_the_last_stop_is_queued_again_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    JobRepo::enqueue(&store, JobSpec::new(JobKind::Optimize, "k"), now_ms()).unwrap();
    // Claimed with a lease of 2 h by the process that was then stopped.
    let job = JobRepo::claim(&store, JobKind::Optimize, now_ms(), 2 * 3600 * 1000)
        .unwrap()
        .unwrap();
    assert_eq!(JobRepo::requeue_expired(&store, now_ms()).unwrap(), 0);
    // What the worker does when it starts.
    assert_eq!(JobRepo::requeue_expired(&store, i64::MAX).unwrap(), 1);
    let row = JobRepo::get(&store, job.id).unwrap().unwrap();
    assert_eq!(row.state, JobState::Queued);
}
