#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{EngineError, ScrobbleService};
use engine_scrobble::AdminPatch;

use crate::common::{Rig, USER, id};
use crate::flow::link_lf;

#[tokio::test]
async fn listenbrainz_token_is_checked_and_stored_sealed() {
    let r = Rig::new().await;
    r.lb.then(
        "/1/validate-token",
        200,
        r#"{"code":200,"valid":false,"message":"Token invalid."}"#,
    );
    let e = r.s.link_listenbrainz(id(USER), "bad").await.unwrap_err();
    assert!(matches!(e, EngineError::Invalid { .. }));
    assert!(
        r.repo
            .raw_account(id(USER), ScrobbleService::ListenBrainz)
            .is_none()
    );

    r.s.link_listenbrainz(id(USER), "secret-token-xyz")
        .await
        .unwrap();
    let a = r
        .repo
        .raw_account(id(USER), ScrobbleService::ListenBrainz)
        .unwrap();
    assert_eq!(a.username.as_deref(), Some("lbuser"));
    assert!(!a.secret_sealed.windows(6).any(|w| w == b"secret"));
    let view = r.s.status(id(USER)).unwrap();
    assert!(view[0].linked && view[0].enabled && !view[1].linked);
}

#[tokio::test]
async fn lastfm_needs_the_admins_key_and_the_state_is_single_use_and_expires() {
    let r = Rig::new().await;
    r.s.set_admin_config(AdminPatch {
        lastfm_api_key: Some(String::new()),
        ..Default::default()
    })
    .unwrap();
    assert!(!r.s.lastfm_available());
    assert!(matches!(
        r.s.lastfm_start(id(USER), "http://me/cb"),
        Err(EngineError::Invalid { .. })
    ));
    r.s.set_admin_config(AdminPatch {
        lastfm_api_key: Some("KEY".into()),
        ..Default::default()
    })
    .unwrap();

    r.lf.always(
        "/2.0/",
        200,
        r#"{"session":{"name":"lfuser","key":"SK-1"}}"#,
    );
    let url = r.s.lastfm_start(id(USER), "http://me/cb").unwrap();
    assert!(url.starts_with(&format!("{}/api/auth/?api_key=KEY&cb=", r.lf.base())));
    let state = url.split("state%3D").nth(1).unwrap().to_owned();
    assert!(matches!(
        r.s.lastfm_callback("nope", "T").await,
        Err(EngineError::NotFound)
    ));
    r.s.lastfm_callback(&state, "T").await.unwrap();
    // The token went to getSession with a signature, and the account holds the session key sealed.
    let q = &r.lf.seen_at("/2.0/")[0];
    assert_eq!(q.form("method").as_deref(), Some("auth.getSession"));
    assert_eq!(q.form("token").as_deref(), Some("T"));
    assert!(q.form("api_sig").is_some());
    let a = r
        .repo
        .raw_account(id(USER), ScrobbleService::LastFm)
        .unwrap();
    assert_eq!(a.username.as_deref(), Some("lfuser"));
    assert!(!a.secret_sealed.windows(4).any(|w| w == b"SK-1"));
    // Second use of the same state fails.
    assert!(matches!(
        r.s.lastfm_callback(&state, "T").await,
        Err(EngineError::NotFound)
    ));

    let url = r.s.lastfm_start(id(USER), "http://me/cb").unwrap();
    let state = url.split("state%3D").nth(1).unwrap().to_owned();
    r.advance(11 * 60_000);
    assert!(matches!(
        r.s.lastfm_callback(&state, "T").await,
        Err(EngineError::NotFound)
    ));
}

#[tokio::test]
async fn admin_secret_is_sealed_and_never_shown_and_addresses_are_checked() {
    let r = Rig::new().await;
    let c = r.s.admin_config();
    assert!(c.lastfm_secret_set);
    assert_eq!(c.lastfm_api_key.as_deref(), Some("KEY"));
    let e =
        r.s.set_admin_config(AdminPatch {
            listenbrainz_url: Some("ftp://x".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert!(matches!(e, EngineError::Invalid { .. }));
    let c =
        r.s.set_admin_config(AdminPatch {
            lastfm_secret: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert!(!c.lastfm_secret_set);
    assert!(!r.s.lastfm_available());
}

#[tokio::test]
async fn unlinking_drops_queued_listens_and_a_switch_pauses_a_link() {
    let r = Rig::new().await;
    link_lf(&r).await;
    r.lf.always("/2.0/", 500, "{}");
    r.play_through().await;
    assert_eq!(r.repo.jobs().len(), 1);
    r.s.set_enabled(id(USER), ScrobbleService::LastFm, false)
        .unwrap();
    r.advance(5000);
    r.play_through().await;
    assert_eq!(r.repo.jobs().len(), 1, "a paused link queues nothing new");
    r.s.unlink(id(USER), ScrobbleService::LastFm).unwrap();
    assert!(r.repo.jobs().is_empty());
    assert!(matches!(
        r.s.set_enabled(id(USER), ScrobbleService::LastFm, true),
        Err(EngineError::NotFound)
    ));
}
