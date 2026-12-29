//! `startScan` and `getScanStatus`: administrators start one, the app sees when it ends.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine_api_opensubsonic::MusicScan;
use engine_domain::{Id, UserRepo};

#[derive(Default)]
struct Rec {
    started: Mutex<Vec<Vec<Id>>>,
    running: AtomicBool,
}

impl MusicScan for Rec {
    fn start(&self, libraries: Vec<Id>) {
        self.started.lock().unwrap().push(libraries);
        self.running.store(true, Ordering::SeqCst);
    }
    fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn an_administrator_scans_the_music_and_the_status_follows() {
    let mut w = world();
    let rec = Arc::new(Rec::default());
    w.app = engine_api_opensubsonic::router_with_scan(
        w.core.clone(),
        w.apps.clone(),
        Arc::clone(&rec) as Arc<dyn MusicScan>,
    );
    let r = w.call("alice", "startScan").await;
    assert_eq!(r["error"]["code"], 50, "{r}");
    assert!(rec.started.lock().unwrap().is_empty());

    let mut policy = UserRepo::get(&w.store, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.store, w.alice, policy).unwrap();
    let r = w.call("alice", "startScan").await;
    assert_eq!(r["scanStatus"]["scanning"], true, "{r}");
    assert_eq!(*rec.started.lock().unwrap(), [vec![w.lib]]);
    // A second tap while it runs starts nothing.
    w.call("alice", "startScan?fullScan=true").await;
    assert_eq!(rec.started.lock().unwrap().len(), 1);
    assert_eq!(
        w.call("alice", "getScanStatus").await["scanStatus"]["scanning"],
        true
    );
    rec.running.store(false, Ordering::SeqCst);
    let st = w.call("alice", "getScanStatus").await;
    assert_eq!(st["scanStatus"]["scanning"], false);
    assert_eq!(st["scanStatus"]["count"], 3);
    assert_eq!(st["scanStatus"]["folderCount"], 2);
}
