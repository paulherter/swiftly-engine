//! Retry with backoff, no retry for a refusal, redirects never followed, the test button.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{NotifyEvent, NotifyRepo};
use std::time::Duration;

use engine_notify::{Msg, TargetPatch};

use crate::common::*;

fn health() -> Msg {
    Msg::Health {
        id: "disk".into(),
        text: "The disk is almost full".into(),
        error: false,
    }
}

#[tokio::test]
async fn a_busy_server_is_retried_until_it_answers() {
    let srv = Server::start().await;
    srv.answer(&[503, 429, 200]);
    let r = rig();
    let t = r
        .notify
        .create(true, input("webhook", srv.url("/h"), &["server_health"]))
        .unwrap();
    r.notify.submit(health());
    srv.wait(3).await;
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok == Some(true)).await;
    assert_eq!(srv.seen().len(), 3);
    assert_eq!(
        r.repo.get(t.id).unwrap().unwrap().last_message.as_deref(),
        Some("delivered (200)")
    );
}

#[tokio::test]
async fn a_dead_server_is_tried_four_times_then_given_up_without_the_address() {
    let srv = Server::start().await;
    srv.answer(&[500, 500, 500, 500, 500]);
    let r = rig();
    let t = r
        .notify
        .create(
            true,
            input("webhook", srv.url("/secret-path-77"), &["server_health"]),
        )
        .unwrap();
    r.notify.submit(health());
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok == Some(false)).await;
    // backoff has 3 waits: 4 attempts, never more.
    assert_eq!(srv.seen().len(), 4);
    let msg = r.repo.get(t.id).unwrap().unwrap().last_message.unwrap();
    assert!(msg.starts_with("gave up after 4 attempts"), "{msg}");
    assert!(
        !msg.contains("secret-path-77") && !msg.contains("127.0.0.1"),
        "{msg}"
    );
}

#[tokio::test]
async fn a_refusal_is_not_retried() {
    let srv = Server::start().await;
    srv.answer(&[404]);
    let r = rig();
    let t = r
        .notify
        .create(true, input("webhook", srv.url("/h"), &["server_health"]))
        .unwrap();
    r.notify.submit(health());
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok == Some(false)).await;
    assert_eq!(srv.seen().len(), 1);
}

#[tokio::test]
async fn a_server_that_says_wait_is_obeyed() {
    let srv = Server::start().await;
    srv.answer_with(429, &[("Retry-After", "0")]);
    let r = rig();
    let t = r
        .notify
        .create(
            true,
            input("webhook", srv.url("/topic"), &["server_health"]),
        )
        .unwrap();
    r.notify.submit(health());
    srv.wait(2).await;
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok == Some(true)).await;
}

#[tokio::test]
async fn redirects_are_never_followed() {
    let other = Server::start().await;
    let srv = Server::start().await;
    srv.answer_with(302, &[("Location", &other.url("/stolen"))]);
    let r = rig();
    let t = r
        .notify
        .create(true, input("webhook", srv.url("/h"), &["server_health"]))
        .unwrap();
    r.notify.submit(health());
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok == Some(false)).await;
    assert_eq!(srv.seen().len(), 1);
    assert!(other.seen().is_empty(), "the redirect target got a request");
    let msg = r.repo.get(t.id).unwrap().unwrap().last_message.unwrap();
    assert!(msg.contains("redirect"), "{msg}");
}

#[tokio::test]
async fn the_test_button_sends_one_message_now_and_reports() {
    let srv = Server::start().await;
    let r = rig();
    // Subscribed to nothing: a test goes out anyway.
    let t = r
        .notify
        .create(
            true,
            input("webhook", srv.url("/h"), &[NotifyEvent::ItemAdded.as_str()]),
        )
        .unwrap();
    let res = r.notify.test(true, t.id).await.unwrap();
    assert!(res.ok, "{res:?}");
    assert_eq!(srv.seen()[0].json()["NotificationType"], "Test");

    srv.answer(&[500]);
    let res = r.notify.test(true, t.id).await.unwrap();
    assert!(!res.ok);
    assert_eq!(srv.seen().len(), 2, "a test is one attempt, no retry");
    assert!(r.notify.test(false, t.id).await.is_err());
}

#[tokio::test]
async fn a_dead_target_does_not_block_a_healthy_one() {
    let dead = Server::start().await;
    let good = Server::start().await;
    // The dead target answers 503 for a long time; each message holds a delivery slot for it.
    dead.answer(&[503; 64]);
    let mut s = schedule();
    s.max_pending_per_target = 2;
    s.max_pending = 200;
    s.backoff = vec![Duration::from_secs(3600)];
    let r = rig_with(s, 1_764_000_000_000);
    r.notify
        .create(true, input("webhook", dead.url("/d"), &["server_health"]))
        .unwrap();
    let good_id = r
        .notify
        .create(true, input("webhook", good.url("/g"), &["server_health"]))
        .unwrap()
        .id;
    // Two messages fill the dead target's share (it keeps them for an hour).
    for _ in 0..2 {
        r.notify.submit(health());
    }
    dead.wait(2).await;
    good.wait(2).await;
    // The healthy target's own share of 2 frees up only once both deliveries are recorded.
    eventually(|| r.repo.results(good_id) == 2).await;
    // Two more: the dead target drops them, the healthy one still gets both.
    for _ in 0..2 {
        r.notify.submit(health());
    }
    assert_eq!(good.wait(4).await.len(), 4);
    assert_eq!(dead.seen().len(), 2);
}

/// The address was wrong, the message waits for its next attempt, an admin corrects the address: the
/// message goes to the new one, and the old one hears nothing more.
#[tokio::test]
async fn a_waiting_message_follows_a_corrected_address() {
    let wrong = Server::start().await;
    wrong.answer(&[503; 8]);
    // Changed while the first attempt is under way: no race with the next one.
    wrong.hold_next();
    let right = Server::start().await;
    let r = rig();
    let t = r
        .notify
        .create(true, input("webhook", wrong.url("/h"), &["server_health"]))
        .unwrap();
    r.notify.submit(health());
    wrong.held().await;
    let patch = TargetPatch {
        url: Some(right.url("/h")),
        ..TargetPatch::default()
    };
    r.notify.update(true, t.id, patch).unwrap();
    wrong.go_on();
    eventually(|| r.repo.get(t.id).unwrap().unwrap().last_ok.is_some()).await;
    assert_eq!(r.repo.get(t.id).unwrap().unwrap().last_ok, Some(true));
    assert_eq!(
        (wrong.wait(1).await.len(), right.wait(1).await.len()),
        (1, 1)
    );
}

/// Switched off while a message waits: nothing more goes there.
#[tokio::test]
async fn a_waiting_message_stops_when_the_target_is_switched_off() {
    let srv = Server::start().await;
    srv.answer(&[503; 8]);
    srv.hold_next();
    let r = rig();
    let t = r
        .notify
        .create(true, input("webhook", srv.url("/h"), &["server_health"]))
        .unwrap();
    r.notify.submit(health());
    srv.held().await;
    let patch = TargetPatch {
        enabled: Some(false),
        ..TargetPatch::default()
    };
    r.notify.update(true, t.id, patch).unwrap();
    srv.go_on();
    // The other three attempts would be 10 ms apart.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(srv.wait(1).await.len(), 1);
}
