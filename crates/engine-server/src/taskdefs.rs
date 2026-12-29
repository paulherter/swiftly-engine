//! The list of background jobs on the job board, with their German texts and how each one is
//! started by hand. The workers report their runs themselves; this file only registers them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use engine_api_jellyfin::tasks::{RunOutcome, TaskTrigger};
use engine_domain::{Event, Id, ScanState};

use crate::config::Config;
use crate::gate::Gate;
use crate::meta::MetaWake;
use crate::ops::Maintenance;
use crate::scanner::LibraryScanner;
use crate::tasks::{Def, Runner, TaskBoard, spawn_job};

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;

/// Failures a scan reported while it ran; the run that ends takes them.
type Notes = Arc<Mutex<Vec<String>>>;

pub struct Parts {
    pub board: TaskBoard,
    pub cfg: Config,
    pub gate: Arc<Gate>,
    pub maintenance: Arc<Maintenance>,
    pub scanner: Arc<dyn LibraryScanner>,
    pub wake: MetaWake,
    pub events: tokio::sync::broadcast::Receiver<Event>,
}

fn every(secs: u64) -> String {
    match secs {
        s if s == DAY => "Jeden Tag".to_owned(),
        s if s == 7 * DAY => "Jede Woche".to_owned(),
        s if s == HOUR => "Jede Stunde".to_owned(),
        s if s.is_multiple_of(HOUR) => format!("Alle {} Stunden", s / HOUR),
        s => format!("Alle {} Minuten", s / 60),
    }
}

fn maintenance_runner(m: &Arc<Maintenance>, key: &'static str) -> Runner {
    let m = Arc::clone(m);
    Runner::Job(Arc::new(move |guard| {
        let m = Arc::clone(&m);
        let spawned = std::thread::Builder::new()
            .name(format!("task-{key}"))
            .spawn(move || m.run_now(key, guard));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "task thread can not start");
        }
    }))
}

pub fn register(p: Parts) {
    let Parts {
        board,
        cfg,
        gate,
        maintenance,
        scanner,
        wake,
        events,
    } = p;
    let notes: Notes = Arc::default();

    // Scan: by hand it runs `scan_all` on its own thread; scans the watcher or the start began
    // are picked up from the events.
    let run_scan = {
        let (scanner, notes) = (Arc::clone(&scanner), Arc::clone(&notes));
        Runner::Job(Arc::new(move |guard| {
            let (scanner, notes) = (Arc::clone(&scanner), Arc::clone(&notes));
            notes.lock().unwrap_or_else(|p| p.into_inner()).clear();
            spawn_job("task-scan", guard, move |_| {
                scanner.scan_all();
                let failed = std::mem::take(&mut *notes.lock().unwrap_or_else(|p| p.into_inner()));
                if failed.is_empty() {
                    Ok(())
                } else {
                    Err(failed.join("; "))
                }
            });
        }))
    };
    board.register(
        Def::new(
            "scan",
            "Mediatheken durchsuchen",
            "Bibliothek",
            "Sucht in deinen Ordnern nach neuen, geänderten und gelöschten Dateien.",
            TaskTrigger::OnChange,
            "Beim Start, wenn sich Dateien ändern und als Gesamtlauf in der Nacht",
        )
        .runner(run_scan),
    );
    spawn_scan_listener(board.clone(), events, notes);

    board.register(
        Def::new(
            "metadata",
            "Metadaten aktualisieren",
            "Bibliothek",
            "Holt Titel, Beschreibungen und Bilder aus NFO-Dateien, deinen Ordnern und TMDB und frischt Einträge auf, die älter als eine Woche sind.",
            TaskTrigger::OnChange,
            "Nach jedem Scan, danach alle 30 Sekunden, solange etwas offen ist",
        )
        .runner({
            let b = board.clone();
            Runner::Signal(Arc::new(move || {
                if b.is_running("metadata") {
                    RunOutcome::AlreadyRunning
                } else {
                    wake.wake();
                    RunOutcome::Started
                }
            }))
        }),
    );

    // Media work follows the night window; "Jetzt starten" opens it for an hour.
    let window = gate.window().label();
    let night = |key: &'static str, name: &'static str, text: &'static str| {
        let (g1, g2, g3) = (Arc::clone(&gate), Arc::clone(&gate), Arc::clone(&gate));
        let b = board.clone();
        Def::new(
            key,
            name,
            "Medien",
            text,
            TaskTrigger::Night {
                start_minute: gate.start_minute(),
            },
            format!("Nachts zwischen {window}, neue Titel gleich nach dem Scan"),
        )
        .window(window.clone())
        .runner(Runner::Signal(Arc::new(move || {
            // The hour is one for all of them: only this task's own run says "already".
            if b.is_running(key) {
                RunOutcome::AlreadyRunning
            } else {
                g1.ask_now(key);
                RunOutcome::Started
            }
        })))
        .cancel(move || g2.stop_now(key))
        .next(move || Some(g3.next_window_start_ms()))
    };
    let on = crate::mediajobs::enabled;
    if on("SWIFTLY_KEYFRAMES") {
        board.register(night(
            "keyframes",
            "Sprungmarken",
            "Liest die Sprungpunkte der Videos, damit Vor- und Zurückspulen schnell geht.",
        ));
    }
    if on("SWIFTLY_SUBTITLES") {
        board.register(night(
            "subtitles",
            "Untertitel auslesen",
            "Zieht eingebettete Text-Untertitel aus den Dateien und legt sie zwischen.",
        ));
    }
    if on("SWIFTLY_TRICKPLAY") {
        board.register(night(
            "trickplay",
            "Vorschaubilder",
            "Erstellt die kleinen Bilder, die beim Spulen über der Leiste erscheinen.",
        ));
    }
    if on("SWIFTLY_SEGMENTS") {
        board.register(night(
            "segments",
            "Intro-Erkennung",
            "Findet Vorspann, Abspann und Rückblick, damit der Überspringen-Knopf erscheint.",
        ));
    }
    if on("SWIFTLY_CHAPTER_IMAGES") {
        board.register(night(
            "chapter-images",
            "Kapitelbilder",
            "Macht zu jedem Kapitel ein Bild für die Kapitelliste.",
        ));
    }
    let mut mixes = night(
        "music-mixes",
        "Für-dich-Mixe",
        "Stellt die Tagesmixe und die Wochen-Tipps für jeden zusammen, der Musik hören darf, damit sie morgens gleich da sind.",
    );
    mixes.trigger_text = format!("Nachts zwischen {window}, sonst beim ersten Öffnen");
    board.register(mixes);
    board.register(night(
        "optimize",
        "Optimierte Versionen",
        "Rechnet große Filme in eine Stufenleiter für schwache Verbindungen um, wenn du es eingeschaltet hast.",
    ));

    // Maintenance.
    let backup_secs = cfg.backup_every_hours.max(1) * HOUR;
    let m = Arc::clone(&maintenance);
    board.register(
        Def::new(
            "backup",
            "Datenbank sichern",
            "Wartung",
            "Legt eine geprüfte Kopie der Datenbank an und räumt alte Kopien weg.",
            TaskTrigger::Interval { secs: backup_secs },
            every(backup_secs),
        )
        .runner(maintenance_runner(&maintenance, "backup"))
        .next(move || i64::try_from(m.next_backup_secs() * 1000).ok()),
    );
    for (key, name, text, secs) in [
        (
            "db-care",
            "Datenbank pflegen",
            "Räumt die Datenbank auf und macht die Datei wöchentlich kleiner, wenn es sich lohnt.",
            DAY,
        ),
        (
            "db-check",
            "Datenbank prüfen",
            "Prüft, ob die Datenbank unbeschädigt ist. Bei einem Schaden stellt der Server beim nächsten Start die letzte gute Sicherung her.",
            7 * DAY,
        ),
        (
            "cache",
            "Zwischenspeicher aufräumen",
            "Löscht alte Vorschaubilder und Bilder, wenn die Ordner zu groß oder zu alt werden.",
            HOUR,
        ),
    ] {
        board.register(
            Def::new(
                key,
                name,
                "Wartung",
                text,
                TaskTrigger::Interval { secs },
                every(secs),
            )
            .runner(maintenance_runner(&maintenance, key)),
        );
    }
}

/// Follows `ScanProgress` events: a scan nobody started by hand becomes a run of "scan".
fn spawn_scan_listener(
    board: TaskBoard,
    mut rx: tokio::sync::broadcast::Receiver<Event>,
    notes: Notes,
) {
    let spawned = std::thread::Builder::new()
        .name("task-scan-events".into())
        .spawn(move || {
            let mut active: HashMap<Id, (u64, u64)> = HashMap::new();
            let mut guard = None;
            loop {
                let ev = match rx.blocking_recv() {
                    Ok(e) => e,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let Event::ScanProgress { library, state, .. } = ev else {
                    continue;
                };
                match &state {
                    ScanState::Parsing { done, total } | ScanState::Probing { done, total } => {
                        active.insert(library, (*done, *total));
                    }
                    ScanState::Checking | ScanState::Walking { .. } | ScanState::Reconciling => {
                        active.insert(library, (0, 0));
                    }
                    ScanState::Failed { reason } => {
                        active.remove(&library);
                        notes
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(reason.clone());
                    }
                    ScanState::Offline => {
                        active.remove(&library);
                        notes
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push("offline".into());
                    }
                    ScanState::Idle | ScanState::Done { .. } => {
                        active.remove(&library);
                    }
                }
                if active.is_empty() {
                    // The end of a scan the watcher or the start began (a run by hand ends in
                    // its own thread and takes the notes itself).
                    if let Some(g) = guard.take() {
                        let failed =
                            std::mem::take(&mut *notes.lock().unwrap_or_else(|p| p.into_inner()));
                        let g: crate::tasks::RunGuard = g;
                        g.finish(if failed.is_empty() {
                            Ok(())
                        } else {
                            Err(failed.join("; "))
                        });
                    }
                } else {
                    if guard.is_none() && !board.is_running("scan") {
                        guard = board.begin("scan");
                    }
                    let (done, total) = active.values().fold((0, 0), |a, v| (a.0 + v.0, a.1 + v.1));
                    board.set_progress("scan", done, total);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "scan events are not followed");
    }
}
