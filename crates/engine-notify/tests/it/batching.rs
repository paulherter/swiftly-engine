//! New titles are batched per scan and series ("3 neue Folgen von X").
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{Event, ItemKind, ScanState, ScanStats};
use engine_notify::{Msg, Notice, group_added};

use crate::common::*;

#[tokio::test]
async fn a_scan_makes_one_message_per_series_not_one_per_episode() {
    let srv = Server::start().await;
    let r = rig();
    let mut inp = input("webhook", srv.url("/h"), &["item_added"]);
    inp.language = Some("de".into());
    r.notify.create(true, inp).unwrap();
    let series = r.lookup.add(ItemKind::Series, "Andor", None);
    let season = r.lookup.add(ItemKind::Season, "Season 1", Some(series));
    let eps: Vec<_> = (1..=3)
        .map(|i| {
            r.lookup
                .add(ItemKind::Episode, &format!("E{i}"), Some(season))
        })
        .collect();
    let movie = r.lookup.add(ItemKind::Movie, "Dune", None);
    // The scan reports in three batches; all of it must come out as two messages.
    for chunk in [
        vec![series, season, eps[0]],
        vec![eps[1]],
        vec![eps[2], movie],
    ] {
        r.hub
            .send(Event::LibraryChanged {
                added: chunk,
                removed: vec![],
                updated: vec![],
            })
            .unwrap();
    }
    let got = srv.wait(2).await;
    let names: Vec<String> = got
        .iter()
        .map(|q| q.json()["Name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        names.contains(&"3 neue Folgen von Andor".to_owned()),
        "{names:?}"
    );
    assert!(
        names.contains(&"Neuer Film: Dune (2024)".to_owned()),
        "{names:?}"
    );
    assert_eq!(got.len(), 2);
}

#[tokio::test]
async fn the_end_of_a_scan_sends_at_once() {
    let srv = Server::start().await;
    let mut s = schedule();
    s.quiet = std::time::Duration::from_secs(3600);
    let r = rig_with(s, 1_764_000_000_000);
    r.notify
        .create(true, input("webhook", srv.url("/h"), &["item_added"]))
        .unwrap();
    let m = r.lookup.add(ItemKind::Movie, "Heat", None);
    r.hub
        .send(Event::LibraryChanged {
            added: vec![m],
            removed: vec![],
            updated: vec![],
        })
        .unwrap();
    r.hub
        .send(Event::ScanProgress {
            library: m,
            state: ScanState::Done {
                stats: ScanStats::default(),
            },
            searchable: true,
        })
        .unwrap();
    let got = srv.wait(1).await;
    assert_eq!(got[0].json()["Name"], "New movie: Heat (2024)");
}

#[test]
fn a_huge_first_scan_is_summed_up() {
    let l = FakeLookup::default();
    let mut ids = Vec::new();
    // 30 series with one episode each, 50 movies, 40 tracks.
    for i in 0..30 {
        let s = l.add(ItemKind::Series, &format!("S{i}"), None);
        ids.push(l.add(ItemKind::Episode, "e", Some(s)));
    }
    for i in 0..50 {
        ids.push(l.add(ItemKind::Movie, &format!("M{i}"), None));
    }
    for _ in 0..40 {
        ids.push(l.add(ItemKind::Track, "t", None));
    }
    // The same id twice counts once.
    ids.push(ids[0]);
    let out: Vec<Notice> = group_added(&ids, &l, 0);
    assert_eq!(out.len(), 10, "capped at ten messages");
    let total: u32 = out
        .iter()
        .map(|n| match &n.msg {
            Msg::Added { count, .. } => *count,
            _ => 0,
        })
        .sum();
    assert_eq!(total, 30 + 50 + 40, "nothing is lost in the summary");
}

#[tokio::test]
async fn ten_failed_sign_ins_in_one_window_make_one_message() {
    let srv = Server::start().await;
    let r = rig();
    let mut inp = input("webhook", srv.url("/h"), &["sign_in_failed"]);
    inp.language = Some("de".into());
    r.notify.create(true, inp).unwrap();
    for i in 0..10 {
        r.hub
            .send(activity(
                "AuthenticationFailed",
                &format!("Sign-in failed for bob{i}"),
                None,
                None,
            ))
            .unwrap();
    }
    let got = srv.wait(1).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].json()["Name"], "10 fehlgeschlagene Anmeldungen");
}

#[tokio::test]
async fn one_failed_sign_in_keeps_its_own_message() {
    let srv = Server::start().await;
    let r = rig();
    r.notify
        .create(true, input("webhook", srv.url("/h"), &["sign_in_failed"]))
        .unwrap();
    r.hub
        .send(activity(
            "AuthenticationFailed",
            "Sign-in failed for bob",
            None,
            None,
        ))
        .unwrap();
    let got = srv.wait(1).await;
    assert_eq!(got[0].json()["Name"], "Sign-in failed");
}
