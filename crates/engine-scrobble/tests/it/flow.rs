#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{PlayPhase, ScrobbleRepo, ScrobbleService};
use engine_scrobble::md5_hex;

use crate::common::{Rig, USER, id};

async fn link_lb(r: &Rig) {
    r.s.link_listenbrainz(id(USER), "tok-123").await.unwrap();
}

pub(crate) async fn link_lf(r: &Rig) {
    r.lf.always(
        "/2.0/",
        200,
        r#"{"session":{"name":"lfuser","key":"SK-1","subscriber":0}}"#,
    );
    let url = r.s.lastfm_start(id(USER), "http://me/cb").unwrap();
    let state = url
        .split("state%3D")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    r.s.lastfm_callback(state, "TOK").await.unwrap();
    // The link call is not a scrobble: forget it so the tests count only what follows.
}

#[tokio::test]
async fn listenbrainz_now_playing_then_one_scrobble_after_half_the_track() {
    let r = Rig::new().await;
    link_lb(&r).await;
    r.s.handle(r.note(PlayPhase::Start, 0)).await;
    // validate + playing_now
    r.lb.wait(2).await;
    let now = r.lb.seen_at("/1/submit-listens");
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].json()["listen_type"], "playing_now");
    assert_eq!(now[0].header("authorization"), Some("Token tok-123"));
    assert!(now[0].json()["payload"][0].get("listened_at").is_none());

    let started = r.now() / 1000;
    for i in 1..=2 {
        r.advance(30_000);
        r.s.handle(r.note(PlayPhase::Progress, i * 30_000)).await;
    }
    assert!(r.repo.jobs().is_empty(), "60 s of 200 s is not half yet");
    r.advance(40_000);
    r.s.handle(r.note(PlayPhase::Progress, 100_000)).await;
    assert_eq!(r.repo.jobs().len(), 1);
    // More reports of the same play add nothing.
    r.advance(30_000);
    r.s.handle(r.note(PlayPhase::Progress, 130_000)).await;
    r.s.handle(r.note(PlayPhase::Stop, 130_000)).await;
    assert_eq!(r.repo.jobs().len(), 1);

    assert_eq!(r.s.run_queue_once().await, 1);
    let sent: Vec<_> =
        r.lb.seen_at("/1/submit-listens")
            .into_iter()
            .filter(|q| q.json()["listen_type"] == "single")
            .collect();
    assert_eq!(sent.len(), 1);
    let p = &sent[0].json()["payload"][0];
    assert_eq!(p["listened_at"], started);
    assert_eq!(p["track_metadata"]["artist_name"], "Daft Punk");
    assert_eq!(p["track_metadata"]["track_name"], "Digital Love");
    assert_eq!(p["track_metadata"]["release_name"], "Discovery");
    assert_eq!(
        p["track_metadata"]["additional_info"]["duration_ms"],
        200_000
    );
    assert_eq!(
        p["track_metadata"]["additional_info"]["recording_mbid"],
        "11111111-1111-1111-1111-111111111111"
    );
    assert!(r.repo.jobs().is_empty());
    let a = r
        .repo
        .raw_account(id(USER), ScrobbleService::ListenBrainz)
        .unwrap();
    assert!(a.last_ok_at.is_some() && a.enabled);
}

#[tokio::test]
async fn a_short_listen_and_an_unlinked_person_scrobble_nothing() {
    let r = Rig::new().await;
    link_lb(&r).await;
    r.s.handle(r.note(PlayPhase::Start, 0)).await;
    r.advance(20_000);
    r.s.handle(r.note(PlayPhase::Stop, 20_000)).await;
    assert!(r.repo.jobs().is_empty());

    r.s.unlink(id(USER), ScrobbleService::ListenBrainz).unwrap();
    r.play_through().await;
    r.advance(1000);
    r.play_through().await;
    assert!(r.repo.jobs().is_empty());
}

#[tokio::test]
async fn failed_sends_stay_queued_and_retry_with_backoff() {
    let r = Rig::new().await;
    link_lb(&r).await;
    r.lb.then("/1/submit-listens", 200, "{}"); // the now playing
    r.lb.then("/1/submit-listens", 503, "{}");
    r.lb.then_with("/1/submit-listens", 429, "{}", &[("Retry-After", "100")]);
    r.play_through().await;
    assert_eq!(r.repo.jobs().len(), 1);

    assert_eq!(r.s.run_queue_once().await, 1);
    let j = r.repo.jobs().remove(0);
    assert_eq!(j.attempts, 1);
    assert_eq!(j.next_at, r.now() + 30_000);
    // Not due yet: nothing is sent.
    assert_eq!(r.s.run_queue_once().await, 0);

    r.advance(30_000);
    assert_eq!(r.s.run_queue_once().await, 1);
    let j = r.repo.jobs().remove(0);
    assert_eq!(j.attempts, 2);
    // The server asked for 100 s, more than the 60 s backoff.
    assert_eq!(j.next_at, r.now() + 100_000);
    assert!(j.last_error.is_some());

    r.advance(100_000);
    assert_eq!(r.s.run_queue_once().await, 1);
    assert!(r.repo.jobs().is_empty());
}

#[tokio::test]
async fn a_wait_from_a_clock_that_ran_ahead_does_not_hold_a_listen() {
    const TEN_YEARS: i64 = 3650 * 86_400_000;
    let r = Rig::new().await;
    link_lb(&r).await;
    r.lb.then("/1/submit-listens", 200, "{}"); // the now playing
    r.lb.then("/1/submit-listens", 503, "{}");
    r.advance(TEN_YEARS);
    r.play_through().await;
    assert_eq!(r.s.run_queue_once().await, 1);
    assert_eq!(r.repo.jobs().len(), 1);
    r.advance(-TEN_YEARS);
    assert_eq!(r.s.run_queue_once().await, 1);
    assert!(r.repo.jobs().is_empty());
}

#[tokio::test]
async fn a_refused_token_unlinks_and_drops_the_listen() {
    let r = Rig::new().await;
    link_lb(&r).await;
    r.lb.then("/1/submit-listens", 200, "{}");
    r.lb.then("/1/submit-listens", 401, "{}");
    r.play_through().await;
    r.s.run_queue_once().await;
    assert!(r.repo.jobs().is_empty());
    let a = r
        .repo
        .raw_account(id(USER), ScrobbleService::ListenBrainz)
        .unwrap();
    assert!(!a.enabled);
    assert!(a.last_error.is_some());
    // Nothing more is queued for a switched-off link.
    r.advance(1000);
    r.play_through().await;
    assert!(r.repo.jobs().is_empty());
}

#[tokio::test]
async fn a_dead_service_never_blocks_playback_and_the_listen_waits() {
    let r = Rig::new().await;
    link_lb(&r).await;
    // Nobody listens there any more.
    r.s.set_admin_config(engine_scrobble::AdminPatch {
        listenbrainz_url: Some("http://127.0.0.1:9".into()),
        ..Default::default()
    })
    .unwrap();
    let t = std::time::Instant::now();
    r.s.handle(r.note(PlayPhase::Start, 0)).await;
    for i in 1..=4 {
        r.advance(30_000);
        r.s.handle(r.note(PlayPhase::Progress, i * 30_000)).await;
    }
    r.s.handle(r.note(PlayPhase::Stop, 120_000)).await;
    assert!(t.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(r.repo.jobs().len(), 1);
    r.s.run_queue_once().await;
    assert_eq!(r.repo.jobs().len(), 1);
    assert_eq!(r.repo.jobs()[0].attempts, 1);
}

#[tokio::test]
async fn lastfm_signs_its_calls_and_handles_error_codes() {
    let r = Rig::new().await;
    link_lf(&r).await;
    let before = r.lf.seen().len();
    r.lf.then("/2.0/", 200, r#"{"nowplaying":{}}"#);
    r.lf.then("/2.0/", 200, r#"{"error":16,"message":"temporary"}"#);
    r.lf.then(
        "/2.0/",
        200,
        r#"{"scrobbles":{"@attr":{"accepted":1,"ignored":0}}}"#,
    );
    r.play_through().await;
    r.lf.wait(before + 1).await;
    let now = r.lf.seen().remove(before);
    assert_eq!(
        now.form("method").as_deref(),
        Some("track.updateNowPlaying")
    );
    assert_eq!(now.form("sk").as_deref(), Some("SK-1"));

    // Error 16 (temporary): retry.
    r.s.run_queue_once().await;
    assert_eq!(r.repo.jobs()[0].attempts, 1);
    r.advance(30_000);
    r.s.run_queue_once().await;
    assert!(r.repo.jobs().is_empty());

    let scrobbles: Vec<_> =
        r.lf.seen()
            .into_iter()
            .filter(|q| q.form("method").as_deref() == Some("track.scrobble"))
            .collect();
    assert_eq!(scrobbles.len(), 2);
    let q = &scrobbles[1];
    assert_eq!(q.form("artist").as_deref(), Some("Daft Punk"));
    assert_eq!(q.form("track").as_deref(), Some("Digital Love"));
    assert_eq!(q.form("album").as_deref(), Some("Discovery"));
    assert_eq!(q.form("duration").as_deref(), Some("200"));
    assert_eq!(q.form("trackNumber").as_deref(), Some("3"));
    assert_eq!(q.form("format").as_deref(), Some("json"));
    // api_sig: MD5 of the sorted name+value pairs (no format, no api_sig) and the secret.
    let mut pairs: Vec<(String, String)> = q
        .text()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .filter(|(k, _)| *k != "format" && *k != "api_sig")
        .map(|(k, _)| (k.to_owned(), q.form(k).unwrap()))
        .collect();
    pairs.sort();
    let mut plain = String::new();
    for (k, v) in &pairs {
        plain.push_str(k);
        plain.push_str(v);
    }
    plain.push_str("SHARED");
    assert_eq!(q.form("api_sig").unwrap(), md5_hex(plain.as_bytes()));
    assert!(
        !q.text().contains("SHARED"),
        "the secret never goes over the wire"
    );
}

#[tokio::test]
async fn lastfm_invalid_session_unlinks() {
    let r = Rig::new().await;
    link_lf(&r).await;
    r.lf.then("/2.0/", 200, "{}"); // now playing
    r.lf.then(
        "/2.0/",
        403,
        r#"{"error":9,"message":"Invalid session key"}"#,
    );
    r.play_through().await;
    r.s.run_queue_once().await;
    assert!(r.repo.jobs().is_empty());
    let a = r
        .repo
        .raw_account(id(USER), ScrobbleService::LastFm)
        .unwrap();
    assert!(!a.enabled);
}

#[tokio::test]
async fn both_services_each_get_the_listen() {
    let r = Rig::new().await;
    link_lb(&r).await;
    link_lf(&r).await;
    r.lf.always("/2.0/", 200, r#"{"scrobbles":{"@attr":{"accepted":1}}}"#);
    r.play_through().await;
    assert_eq!(r.repo.jobs().len(), 2);
    assert_eq!(r.s.run_queue_once().await, 2);
    assert!(r.repo.jobs().is_empty());
    let queue_state = r.s.status(id(USER)).unwrap();
    assert!(queue_state.iter().all(|a| a.linked && a.pending == 0));
    assert!(
        r.repo
            .queue_pending(id(USER), ScrobbleService::LastFm)
            .unwrap()
            == 0
    );
}

#[tokio::test]
async fn a_refused_link_is_told_once() {
    let r = Rig::new().await;
    link_lb(&r).await;
    let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let t = std::sync::Arc::clone(&told);
    r.s.on_refused(std::sync::Arc::new(move |u, s| {
        t.lock().unwrap().push((u, s))
    }));
    r.lb.then("/1/submit-listens", 503, "{}");
    r.lb.then("/1/submit-listens", 503, "{}");
    r.lb.always("/1/submit-listens", 401, "{}");
    r.play_through().await;
    r.advance(1000);
    r.play_through().await;
    for _ in 0..3 {
        r.advance(3_600_000);
        r.s.run_queue_once().await;
    }
    assert_eq!(*told.lock().unwrap(), [(id(USER), "ListenBrainz")]);
    assert!(r.repo.jobs().is_empty());
}

#[tokio::test]
async fn a_service_that_is_away_for_days_gets_the_listen_later() {
    let r = Rig::new().await;
    link_lb(&r).await;
    r.lb.always("/1/submit-listens", 503, "{}");
    r.play_through().await;
    for _ in 0..24 * 5 {
        r.advance(3_600_000);
        r.s.run_queue_once().await;
    }
    assert_eq!(r.repo.jobs().len(), 1, "five days are not the end");
    r.lb.always("/1/submit-listens", 200, "{}");
    r.advance(3_600_000);
    r.s.run_queue_once().await;
    assert!(r.repo.jobs().is_empty());
}
