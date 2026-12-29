//! Which event reaches which target; the hub feed for playback, sign-in and requests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::Event;
use engine_domain::Id;
use engine_domain::requests::RequestState;
use engine_notify::Msg;

use crate::common::*;

#[tokio::test]
async fn every_target_gets_only_what_it_asked_for() {
    let a = Server::start().await;
    let b = Server::start().await;
    let c = Server::start().await;
    let r = rig();
    r.notify
        .create(true, input("webhook", a.url("/a"), &["playback_start"]))
        .unwrap();
    r.notify
        .create(
            true,
            input(
                "webhook",
                b.url("/b"),
                &["playback_start", "sign_in_failed"],
            ),
        )
        .unwrap();
    let off = r
        .notify
        .create(
            true,
            input(
                "webhook",
                c.url("/c"),
                &["playback_start", "sign_in_failed"],
            ),
        )
        .unwrap();
    r.notify
        .update(
            true,
            off.id,
            engine_notify::TargetPatch {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let item = Id::from_bytes([7; 16]);
    r.hub
        .send(activity(
            "VideoPlayback",
            "anna is playing Dune",
            Some("Swiftly on iPhone (direct)"),
            Some(item),
        ))
        .unwrap();
    r.hub
        .send(activity(
            "AuthenticationFailed",
            "Sign-in failed for bob",
            Some("web on Safari from 10.0.0.9"),
            None,
        ))
        .unwrap();
    // A line that no event covers makes nothing.
    r.hub
        .send(activity("AdminChange", "policy: x", None, None))
        .unwrap();
    let got_b = b.wait(2).await;
    let got_a = a.wait(1).await;
    assert_eq!(got_a.len(), 1);
    let p = got_a[0].json();
    assert_eq!(p["NotificationType"], "PlaybackStart");
    assert_eq!(p["NotificationUsername"], "anna");
    assert_eq!(p["ItemName"], "Dune");
    assert_eq!(p["ItemId"], item.to_string());
    let kinds: Vec<_> = got_b
        .iter()
        .map(|q| q.json()["NotificationType"].as_str().unwrap().to_owned())
        .collect();
    assert!(kinds.contains(&"AuthenticationFailure".to_owned()));
    assert!(c.seen().is_empty(), "a disabled target is silent");
}

#[tokio::test]
async fn a_request_is_announced_once_when_it_is_approved_and_when_it_is_available() {
    let srv = Server::start().await;
    let now = 1_764_000_000_000;
    let r = rig_with(schedule(), now);
    r.notify
        .create(
            true,
            input(
                "webhook",
                srv.url("/h"),
                &["request_approved", "request_available", "server_update"],
            ),
        )
        .unwrap();
    let id = Id::from_bytes([9; 16]);
    let set = |s: RequestState, at: i64| {
        r.lookup.requests.lock().unwrap().insert(id, brief(s, at));
        r.hub.send(Event::RequestChanged { request: id }).unwrap();
    };
    // Each step is seen before the next one starts (the worker reads the state when it looks).
    set(RequestState::Pending, now - 1000);
    set(RequestState::Approved, now - 500);
    srv.wait(1).await;
    set(RequestState::Available, now - 100);
    srv.wait(2).await;
    // The same state again (a progress tick) makes nothing; the marker proves it was handled.
    set(RequestState::Available, now - 50);
    r.notify.submit(Msg::Update {
        version: "2".into(),
    });
    srv.wait(3).await;
    let got = srv.seen();
    let kinds: Vec<_> = got
        .iter()
        .map(|q| q.json()["NotificationType"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        ["RequestApproved", "RequestAvailable", "ApplicationUpdate"]
    );
    assert_eq!(got[1].json()["ItemName"], "Dune");
}

#[tokio::test]
async fn a_request_the_watchlist_made_is_announced_as_auto_requested() {
    let srv = Server::start().await;
    let now = 1_764_000_000_000;
    let r = rig_with(schedule(), now);
    r.notify
        .create(
            true,
            input(
                "webhook",
                srv.url("/h"),
                &["request_auto_requested", "request_pending", "server_update"],
            ),
        )
        .unwrap();
    let id = Id::from_bytes([8; 16]);
    r.lookup.watchlist.lock().unwrap().insert(id);
    r.lookup
        .requests
        .lock()
        .unwrap()
        .insert(id, brief(RequestState::Pending, now - 500));
    r.hub.send(Event::RequestChanged { request: id }).unwrap();
    srv.wait(1).await;
    // A later change of the same request is not a new auto-request.
    r.lookup
        .requests
        .lock()
        .unwrap()
        .insert(id, brief(RequestState::Approved, now - 100));
    r.hub.send(Event::RequestChanged { request: id }).unwrap();
    r.notify.submit(Msg::Update {
        version: "2".into(),
    });
    srv.wait(2).await;
    let got = srv.seen();
    assert_eq!(got[0].json()["NotificationType"], "RequestAutoRequested");
    assert!(
        got[0].text().contains("watchlist") || got[0].text().contains("Merkliste"),
        "the notice says where it came from: {}",
        got[0].text()
    );
    assert_eq!(got[1].json()["NotificationType"], "ApplicationUpdate");
}

#[tokio::test]
async fn an_old_request_seen_after_a_restart_is_not_announced() {
    let srv = Server::start().await;
    let now = 1_764_000_000_000;
    let r = rig_with(schedule(), now);
    r.notify
        .create(
            true,
            input(
                "webhook",
                srv.url("/h"),
                &["request_available", "server_update"],
            ),
        )
        .unwrap();
    let old = Id::from_bytes([1; 16]);
    r.lookup
        .requests
        .lock()
        .unwrap()
        .insert(old, brief(RequestState::Available, now - 3_600_000));
    r.hub.send(Event::RequestChanged { request: old }).unwrap();
    // Marker: the next message proves the old one was looked at and dropped.
    r.notify.submit(Msg::Update {
        version: "9.9".into(),
    });
    let got = srv.wait(1).await;
    assert_eq!(got[0].json()["NotificationType"], "ApplicationUpdate");
    assert_eq!(got[0].json()["NewVersion"], "9.9");
    assert_eq!(srv.seen().len(), 1);
}

#[tokio::test]
async fn a_playback_stop_body_names_user_item_ids_and_progress() {
    let srv = Server::start().await;
    let r = rig();
    r.notify
        .create(true, input("webhook", srv.url("/h"), &["playback_stop"]))
        .unwrap();
    let item = r.lookup.add(engine_domain::ItemKind::Movie, "Dune", None);
    r.lookup.providers.lock().unwrap().insert(
        item,
        vec![("Tmdb", "438631".into()), ("Imdb", "tt1160419".into())],
    );
    let user = Id::from_bytes([3; 16]);
    r.hub
        .send(Event::ActivityLog {
            text: "anna stopped playing Dune".into(),
            severity: "info".into(),
            kind: "VideoPlaybackStopped".into(),
            overview: Some("Swiftly on iPhone (DirectPlay)".into()),
            item: Some(item),
            user: Some(user),
            play: Some(engine_domain::PlayFacts {
                position_ms: 5_400_000,
                completed: true,
                client: "Swiftly".into(),
                device_name: "iPhone".into(),
            }),
        })
        .unwrap();
    let got = srv.wait(1).await;
    let p = got[0].json();
    assert_eq!(p["NotificationType"], "PlaybackStop");
    assert_eq!(p["UserId"], user.to_string());
    assert_eq!(p["UserName"], "anna");
    assert_eq!(p["ItemType"], "Movie");
    assert_eq!(p["ProviderIds"]["Tmdb"], "438631");
    assert_eq!(p["ProviderIds"]["Imdb"], "tt1160419");
    assert_eq!(p["PlaybackPositionTicks"], 54_000_000_000i64);
    assert_eq!(p["PlayedToCompletion"], true);
    assert_eq!(p["DeviceName"], "iPhone");
    assert_eq!(p["ClientName"], "Swiftly");
}
