//! Scrobbling routes and the whole path from a play report to the service (mock servers, no network).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_core::{ProgressKind, ProgressReport};
use engine_domain::{Id, ItemKind, ItemRepo, ScrobbleService, SettingRepo};
use engine_requests::crypto::Seal;
use engine_scrobble::memory::MemoryRepo;
use engine_scrobble::mock::Server;
use engine_scrobble::{ScrobbleConfig, Scrobbler, TrackLookup, TrackMeta};
use serde_json::json;

use crate::common::*;

struct Tracks(Id);

impl TrackLookup for Tracks {
    fn track(&self, item: Id) -> Option<TrackMeta> {
        (item == self.0).then(|| TrackMeta {
            artist: "Boards of Canada".into(),
            title: "Roygbiv".into(),
            album: Some("Music Has the Right to Children".into()),
            track_no: Some(5),
            duration_ms: Some(150_000),
            mbid_track: None,
            mbid_artist: None,
            mbid_release: None,
        })
    }
}

struct Rig {
    w: World,
    s: Scrobbler,
    repo: Arc<MemoryRepo>,
    lb: Server,
    lf: Server,
    track: Id,
}

async fn rig() -> Rig {
    let mut w = world();
    let dir = engine_domain::DirRef {
        library: w.lib_movies,
        abs_path: w.root.join("movies"),
    };
    let track = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Track,
            "Roygbiv",
            "track:roygbiv",
            None,
            None,
            vec![file(&dir, "roygbiv.flac", 1000)],
        )],
    )
    .unwrap()[0];
    let repo = Arc::new(MemoryRepo::default());
    let clock = Arc::clone(&w.clock);
    let s = Scrobbler::new(ScrobbleConfig {
        repo: Arc::clone(&repo) as Arc<dyn engine_domain::ScrobbleRepo>,
        settings: Arc::new(w.repos.clone()) as Arc<dyn SettingRepo>,
        lookup: Arc::new(Tracks(track)),
        seal: Seal::new(b"master"),
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        version: "t".into(),
    });
    w.core.set_play_sink(Arc::new(s.clone()));
    w.app = w.app.clone().layer(Extension(s.clone()));
    let (lb, lf) = (Server::start().await, Server::start().await);
    lb.always(
        "/1/validate-token",
        200,
        r#"{"valid":true,"user_name":"lbuser"}"#,
    );
    lf.always(
        "/2.0/",
        200,
        r#"{"session":{"name":"lfuser","key":"SK"},"scrobbles":{"@attr":{"accepted":1}}}"#,
    );
    Rig {
        w,
        s,
        repo,
        lb,
        lf,
        track,
    }
}

fn req(method: Method, uri: &str, t: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(method).token(t).json(body)
}

#[tokio::test]
async fn admin_sets_the_lastfm_app_and_a_person_links_listenbrainz() {
    let r = rig().await;
    let (root, bob) = (r.w.login("root").await, r.w.login("bob").await);
    // Not for ordinary users.
    let res = r.w.send(get("/admin/scrobbling").token(&bob)).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    let res = r
        .w
        .send(req(
            Method::PUT,
            "/admin/scrobbling",
            &root,
            json!({"lastfmApiKey": "K1", "lastfmApiSecret": "S3CRET", "listenbrainzUrl": r.lb.base(),
                   "lastfmUrl": format!("{}/2.0/", r.lf.base())}),
        ))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    let text = String::from_utf8(res.body.clone()).unwrap();
    assert!(!text.contains("S3CRET"));
    assert_eq!(
        res.json()["lastfm"],
        json!({"apiKey": "K1", "secretSet": true})
    );

    // Link ListenBrainz: a wrong token is refused, a right one is stored and never shown again.
    r.lb.then("/1/validate-token", 200, r#"{"valid":false}"#);
    let res =
        r.w.send(req(
            Method::PUT,
            "/me/scrobbling",
            &bob,
            json!({"listenbrainzToken": "wrong"}),
        ))
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    let res =
        r.w.send(req(
            Method::PUT,
            "/me/scrobbling",
            &bob,
            json!({"listenbrainzToken": "good-token-1"}),
        ))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(
        !String::from_utf8(res.body.clone())
            .unwrap()
            .contains("good-token-1")
    );
    let lb = &res.json()["services"][0];
    assert_eq!(lb["service"], "listenbrainz");
    assert_eq!(
        (lb["linked"].clone(), lb["username"].clone()),
        (json!(true), json!("lbuser"))
    );
    assert_eq!(res.json()["services"][1]["available"], true);

    // Pause, then unlink.
    let res =
        r.w.send(req(
            Method::PUT,
            "/me/scrobbling",
            &bob,
            json!({"listenbrainzEnabled": false}),
        ))
        .await;
    assert_eq!(res.json()["services"][0]["enabled"], false);
    let res =
        r.w.send(
            get("/me/scrobbling?service=listenbrainz")
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(res.json()["services"][0]["linked"], false);
    let res =
        r.w.send(
            get("/me/scrobbling?service=nope")
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn lastfm_link_through_the_callback_page() {
    let r = rig().await;
    let (root, bob) = (r.w.login("root").await, r.w.login("bob").await);
    // Without the admin's key there is nothing to start.
    let res =
        r.w.send(
            get("/me/scrobbling/lastfm/start")
                .method(Method::POST)
                .token(&bob),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    r.w.send(req(
        Method::PUT,
        "/admin/scrobbling",
        &root,
        json!({"lastfmApiKey": "K1", "lastfmApiSecret": "S", "lastfmUrl": format!("{}/2.0/", r.lf.base())}),
    ))
    .await;
    let res =
        r.w.send(
            get("/me/scrobbling/lastfm/start")
                .method(Method::POST)
                .token(&bob)
                .header("host", "swiftly.example:8090"),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK);
    let url = res.json()["authUrl"].as_str().unwrap().to_owned();
    assert!(url.contains("api_key=K1"));
    assert!(url.contains("http%3A%2F%2Fswiftly.example%3A8090%2Fswiftly%2Fv1%2Fme%2Fscrobbling%2Flastfm%2Fcallback%3Fstate%3D"));
    let state = url.split("state%3D").nth(1).unwrap().to_owned();

    // The browser comes back without any token of ours: the state is the proof.
    let res =
        r.w.send(get(&format!(
            "/me/scrobbling/lastfm/callback?state={state}&token=TT"
        )))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    let res =
        r.w.send(get(&format!(
            "/me/scrobbling/lastfm/callback?state={state}&token=TT"
        )))
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let res = r.w.send(get("/me/scrobbling").token(&bob)).await;
    assert_eq!(res.json()["services"][1]["linked"], true);
    assert_eq!(res.json()["services"][1]["username"], "lfuser");
}

#[tokio::test]
async fn a_music_play_report_becomes_now_playing_and_one_scrobble() {
    let r = rig().await;
    let bob = r.w.login("bob").await;
    r.w.send(req(
        Method::PUT,
        "/admin/scrobbling",
        &r.w.login("root").await,
        json!({"listenbrainzUrl": r.lb.base()}),
    ))
    .await;
    let res =
        r.w.send(req(
            Method::PUT,
            "/me/scrobbling",
            &bob,
            json!({"listenbrainzToken": "tok"}),
        ))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    r.s.spawn();

    // Both APIs end in `report_progress_ex`: drive that.
    let s = r.w.session(&bob);
    let report = |kind, pos| ProgressReport {
        kind,
        item: r.track,
        position_ms: Some(pos),
    };
    r.w.core
        .report_progress(&s, report(ProgressKind::Start, 0))
        .unwrap();
    r.lb.wait(2).await; // validate + now playing
    for i in 1..=4 {
        r.w.clock.fetch_add(30_000, Ordering::SeqCst);
        r.w.core
            .report_progress(&s, report(ProgressKind::Progress, i * 30_000))
            .unwrap();
    }
    r.lb.wait(3).await;
    let sent = r.lb.seen_at("/1/submit-listens");
    assert_eq!(sent[0].json()["listen_type"], "playing_now");
    let single = sent
        .iter()
        .find(|q| q.json()["listen_type"] == "single")
        .unwrap();
    assert_eq!(
        single.json()["payload"][0]["track_metadata"]["track_name"],
        "Roygbiv"
    );
    assert_eq!(single.header("authorization"), Some("Token tok"));
    r.w.core
        .report_progress(&s, report(ProgressKind::Stop, 130_000))
        .unwrap();
    assert!(
        r.repo
            .raw_account(s.user.id, ScrobbleService::ListenBrainz)
            .is_some()
    );
}

#[tokio::test]
async fn songs_heard_offline_come_later_with_their_time_and_once() {
    let r = rig().await;
    let (root, bob) = (r.w.login("root").await, r.w.login("bob").await);
    r.w.send(req(
        Method::PUT,
        "/admin/scrobbling",
        &root,
        json!({"listenbrainzUrl": r.lb.base()}),
    ))
    .await;
    r.w.send(req(
        Method::PUT,
        "/me/scrobbling",
        &bob,
        json!({"listenbrainzToken": "tok"}),
    ))
    .await;
    r.s.spawn();
    let now = r.w.clock.load(Ordering::SeqCst);
    let film = r.w.movie;
    let body = json!({"plays": [
        {"itemId": r.track, "at": now - 7_200_000},
        {"itemId": r.track, "at": now - 3_600_000},
        {"itemId": film, "at": now - 3_600_000},
    ]});
    let send = || req(Method::POST, "/me/plays", &bob, body.clone());
    let res = r.w.send(send()).await;
    assert_eq!(
        res.json(),
        json!({"counted": 2, "known": 0, "missing": 1}),
        "a film is no song"
    );
    let res = r.w.send(send()).await;
    assert_eq!(res.json(), json!({"counted": 0, "known": 2, "missing": 1}));
    r.lb.wait(3).await; // the token and two songs
    let mut times: Vec<i64> =
        r.lb.seen_at("/1/submit-listens")
            .iter()
            .map(|q| q.json()["payload"][0]["listened_at"].as_i64().unwrap())
            .collect();
    times.sort_unstable();
    assert_eq!(times, [(now - 7_200_000) / 1000, (now - 3_600_000) / 1000]);
}
