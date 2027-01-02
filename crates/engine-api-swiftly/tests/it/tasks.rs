//! The Aufgaben and Sicherungen routes: administrator only, the list comes from the host, run
//! starts once, restore needs the confirmation and answers refusals in German.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::{Arc, Mutex};

use axum::Extension;
use axum::http::{Method, StatusCode};
use common::{get, world};
use engine_api_swiftly::{
    BackupError, BackupHost, BackupInfo, CancelOutcome, NightWindow, RestoreInfo, RunOutcome,
    TaskFailure, TaskHost, TaskInfo, TaskRun, TaskState, TaskStats, TaskTrigger,
};
use serde_json::json;

#[derive(Default)]
struct Host {
    started: Mutex<Vec<String>>,
    running: Mutex<bool>,
    night: Mutex<(u32, u32)>,
}

impl TaskHost for Host {
    fn tasks(&self) -> Vec<TaskInfo> {
        let backup = TaskInfo {
            key: "backup".into(),
            name: "Datenbank sichern".into(),
            description: "Legt eine Kopie an.".into(),
            category: "Wartung".into(),
            trigger: TaskTrigger::Interval { secs: 86_400 },
            trigger_text: "Jeden Tag".into(),
            trigger_window: None,
            state: TaskState::Idle,
            progress: None,
            last: Some(TaskRun {
                started_ms: 1000,
                duration_ms: 250,
                ok: false,
                error: Some("no space left".into()),
                error_text: Some("Auf dem Speicher ist kein Platz mehr.".into()),
            }),
            stats: None,
            warning: None,
            next_ms: Some(5000),
            can_run: true,
            can_cancel: false,
        };
        let trickplay = TaskInfo {
            key: "trickplay".into(),
            name: "Vorschaubilder".into(),
            trigger: TaskTrigger::Night { start_minute: 1380 },
            trigger_window: Some("23–07 Uhr".into()),
            stats: Some(TaskStats {
                done: 1,
                todo: 2,
                failed: 1,
                failures: vec![TaskFailure {
                    title: "Kaputter Film".into(),
                    reason: "no video size".into(),
                    reason_text: "Die Datei hat kein lesbares Videobild.".into(),
                }],
                counted_ms: 777,
            }),
            warning: Some("Dieses ffmpeg kann keine Fingerabdrücke.".into()),
            next_ms: Some(9000),
            last: None,
            ..backup.clone()
        };
        vec![backup, trickplay]
    }
    fn night_window(&self) -> Option<NightWindow> {
        let (start_minute, end_minute) = *self.night.lock().unwrap();
        Some(NightWindow {
            start_minute,
            end_minute,
            fixed: false,
        })
    }
    fn set_night_window(&self, start: u32, end: u32) -> engine_domain::Result<()> {
        if start == end {
            return Err(engine_domain::EngineError::invalid("endMinute", "same"));
        }
        *self.night.lock().unwrap() = (start, end);
        Ok(())
    }
    fn run(&self, key: &str) -> RunOutcome {
        if key != "backup" {
            return RunOutcome::Unknown;
        }
        let mut r = self.running.lock().unwrap();
        if *r {
            return RunOutcome::AlreadyRunning;
        }
        *r = true;
        self.started.lock().unwrap().push(key.into());
        RunOutcome::Started
    }
    fn cancel(&self, key: &str) -> CancelOutcome {
        if key == "backup" {
            CancelOutcome::Unsupported
        } else {
            CancelOutcome::Unknown
        }
    }
}

struct Files;

fn backup(id: &str, reason: &'static str) -> BackupInfo {
    BackupInfo {
        id: id.into(),
        created_ms: 1_700_000_000_000,
        bytes: 4096,
        reason,
    }
}

impl BackupHost for Files {
    fn list(&self) -> Vec<BackupInfo> {
        vec![backup("engine-20231114-221320", "auto")]
    }
    fn schedule(&self) -> (u64, usize, usize) {
        (24, 7, 4)
    }
    fn create(&self) -> Result<BackupInfo, BackupError> {
        Ok(backup("engine-20231114-221400-manual", "manual"))
    }
    fn file(&self, _id: &str) -> Option<std::path::PathBuf> {
        None
    }
    fn restore(&self, id: &str) -> Result<RestoreInfo, BackupError> {
        match id {
            "engine-20231114-221320" => Ok(RestoreInfo {
                safety_copy: backup("pre-restore-20231114-230000", "restore"),
            }),
            "kaputt" => Err(BackupError::Invalid(
                "Diese Sicherung ist beschädigt.".into(),
            )),
            "voll" => Err(BackupError::Failed("disk full".into())),
            _ => Err(BackupError::NotFound),
        }
    }
}

fn world_with_hosts(host: &Arc<Host>) -> common::World {
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::clone(host) as Arc<dyn TaskHost>))
        .layer(Extension(Arc::new(Files) as Arc<dyn BackupHost>));
    w
}

#[tokio::test]
async fn only_administrators_reach_tasks_and_backups() {
    let w = world_with_hosts(&Arc::default());
    let alice = w.login("alice").await;
    for (m, uri) in [
        (Method::GET, "/admin/tasks"),
        (Method::POST, "/admin/tasks/backup/run"),
        (Method::POST, "/admin/tasks/backup/cancel"),
        (Method::GET, "/admin/backups"),
        (Method::POST, "/admin/backups"),
        (
            Method::GET,
            "/admin/backups/engine-20231114-221320/download",
        ),
    ] {
        let r = w.send(get(uri).method(m.clone())).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {uri}");
        let r = w.send(get(uri).method(m.clone()).token(&alice)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri}");
    }
    let r = w
        .send(
            get("/admin/backups/engine-20231114-221320/restore")
                .method(Method::POST)
                .json(json!({"confirm": true}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_media_task_row_carries_its_counts_and_failures() {
    let w = world_with_hosts(&Arc::default());
    let root = w.login("root").await;
    let j = w.send(get("/admin/tasks").token(&root)).await.json();
    // tasks that do not count have no stats
    assert!(j["tasks"][0]["stats"].is_null());
    assert!(j["tasks"][0]["warning"].is_null());
    assert_eq!(
        j["tasks"][1]["warning"],
        "Dieses ffmpeg kann keine Fingerabdrücke."
    );
    let s = &j["tasks"][1]["stats"];
    assert_eq!(
        (&s["done"], &s["todo"], &s["failed"]),
        (&json!(1), &json!(2), &json!(1))
    );
    assert_eq!(s["nextWindow"], 9000);
    assert_eq!(s["countedAt"], 777);
    assert_eq!(s["failures"][0]["title"], "Kaputter Film");
    assert_eq!(s["failures"][0]["reason"], "no video size");
    assert_eq!(
        s["failures"][0]["reasonText"],
        "Die Datei hat kein lesbares Videobild."
    );
}

#[tokio::test]
async fn the_night_window_is_read_and_moved_by_an_administrator() {
    let w = world_with_hosts(&Arc::default());
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let put = |token: &str, body| {
        get("/admin/tasks/night-window")
            .method(Method::PUT)
            .json(body)
            .token(token)
    };
    let cheap = json!({"startMinute": 1320, "endMinute": 360});
    let r = w.send(put(&alice, cheap.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(put(&root, cheap)).await;
    assert_eq!(r.status, StatusCode::OK);
    let night = json!({"startMinute": 1320, "endMinute": 360, "fixed": false});
    assert_eq!(r.json(), night);
    let r = w
        .send(put(&root, json!({"startMinute": 5, "endMinute": 5})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let j = w.send(get("/admin/tasks").token(&root)).await.json();
    assert_eq!(j["nightWindow"], night);
}

#[tokio::test]
async fn the_list_and_run_follow_the_host() {
    let host = Arc::new(Host::default());
    let w = world_with_hosts(&host);
    let root = w.login("root").await;
    let r = w.send(get("/admin/tasks").token(&root)).await;
    assert_eq!(r.status, StatusCode::OK);
    let t = &r.json()["tasks"][0];
    assert_eq!(t["key"], "backup");
    assert_eq!(t["trigger"], "interval");
    assert_eq!(t["triggerText"], "Jeden Tag");
    assert_eq!(t["state"], "idle");
    assert_eq!(t["last"]["ok"], false);
    assert_eq!(
        t["last"]["errorText"],
        "Auf dem Speicher ist kein Platz mehr."
    );
    assert_eq!(t["nextRunAt"], 5000);

    let run = || {
        get("/admin/tasks/backup/run")
            .method(Method::POST)
            .token(&root)
    };
    let r = w.send(run()).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(r.json()["started"], true);
    // The second press while it runs does nothing.
    let r = w.send(run()).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["started"], false);
    assert_eq!(r.json()["reason"], "already_running");
    assert_eq!(host.started.lock().unwrap().len(), 1);

    let r = w
        .send(
            get("/admin/tasks/nope/run")
                .method(Method::POST)
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(
            get("/admin/tasks/backup/cancel")
                .method(Method::POST)
                .token(&root),
        )
        .await;
    assert_eq!(r.json()["cancelled"], false);
    assert_eq!(r.json()["reason"], "unsupported");
}

#[tokio::test]
async fn backups_list_create_and_restore_with_confirmation() {
    let w = world_with_hosts(&Arc::default());
    let root = w.login("root").await;
    let r = w.send(get("/admin/backups").token(&root)).await;
    let v = r.json();
    assert_eq!(v["backups"][0]["id"], "engine-20231114-221320");
    assert_eq!(v["backups"][0]["reason"], "auto");
    assert_eq!(v["everyHours"], 24);

    let r = w
        .send(get("/admin/backups").method(Method::POST).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(r.json()["backup"]["reason"], "manual");

    let restore = |id: &str, body: serde_json::Value| {
        get(&format!("/admin/backups/{id}/restore"))
            .method(Method::POST)
            .json(body)
            .token(&root)
    };
    // Without the confirmation nothing happens.
    let r = w
        .send(restore("engine-20231114-221320", json!({"confirm": false})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(restore("engine-20231114-221320", json!({"confirm": true})))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["restarting"], true);
    assert_eq!(r.json()["safetyCopy"]["reason"], "restore");
    let r = w.send(restore("kaputt", json!({"confirm": true}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["message"], "Diese Sicherung ist beschädigt.");
    let r = w.send(restore("voll", json!({"confirm": true}))).await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(r.json()["code"], "disk_full");
    let r = w.send(restore("unknown", json!({"confirm": true}))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn without_a_host_the_lists_are_empty() {
    let w = world();
    let root = w.login("root").await;
    let r = w.send(get("/admin/tasks").token(&root)).await;
    assert_eq!(r.json()["tasks"], json!([]));
    let r = w.send(get("/admin/backups").token(&root)).await;
    assert_eq!(r.json()["available"], false);
}

#[tokio::test]
async fn a_task_carries_a_stable_group_and_its_schedule_as_data() {
    let host = Arc::new(Host::default());
    let w = world_with_hosts(&host);
    let root = w.login("root").await;
    let r = w.send(get("/admin/tasks").token(&root)).await;
    let t = &r.json()["tasks"][0];
    assert_eq!(t["categoryKey"], "maintenance");
    assert_eq!(t["schedule"], json!({"kind": "interval", "secs": 86_400}));
}
