//! SEC-3: parental "block unrated items" and the remote bitrate limit, as Jellyfin clients see them.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::{
    Id, Policy, SettingRepo, UnratedItem, UserItemData, UserItemDataRepo, UserRepo,
};
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
use serde_json::{Value, json};

fn manager(tag: &str) -> TranscodeManager {
    let root = std::env::temp_dir().join(format!("engine-sec3-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    )
}

fn user(w: &World, name: &str, policy: Policy) -> Id {
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    UserRepo::create(
        &w.repos,
        engine_domain::NewUser {
            name: name.into(),
            password_hash: Some(pw),
            policy,
            now: 1,
        },
    )
    .unwrap()
    .id
}

/// Rated: the movie, the series, the season and episode 1. Unrated: the private movie and episode 2.
fn rate(w: &World) {
    let r = &w.repos;
    r.set_official_rating(w.movie, Some("PG")).unwrap();
    for id in [w.series, w.season1, w.ep1] {
        r.set_official_rating(id, Some("TV-14")).unwrap();
    }
    r.set_official_rating(w.secret_movie, None).unwrap();
    r.set_official_rating(w.ep2, None).unwrap();
}

async fn body(w: &World, tok: &str, path: &str) -> String {
    let r = w.send(get(path).token(tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}");
    String::from_utf8_lossy(&r.body).into_owned()
}

fn watched_ep1(w: &World, uid: Id) {
    let mut d = UserItemData::new(uid, "series:1:s1e1", 1);
    d.played = true;
    d.play_count = 1;
    d.last_played_at = Some(1_700_000_000_000);
    UserItemDataRepo::set(&w.repos, d).unwrap();
}

#[tokio::test]
async fn blocked_user_does_not_see_unrated_movies_and_episodes_but_others_do() {
    let w = world();
    rate(&w);
    let blocked = user(
        &w,
        "dave",
        Policy {
            block_unrated_items: vec![UnratedItem::Movie, UnratedItem::Series],
            ..Policy::default()
        },
    );
    // blocks only music: movies stay visible
    let music_only = user(
        &w,
        "frank",
        Policy {
            block_unrated_items: vec![UnratedItem::Music],
            ..Policy::default()
        },
    );
    let open = user(&w, "erin", Policy::default());
    for u in [blocked, open, music_only] {
        watched_ep1(&w, u);
    }
    let (secret, ep2) = (w.secret_movie.to_string(), w.ep2.to_string());
    let (movie, ep1) = (w.movie.to_string(), w.ep1.to_string());

    let dave = w.login("dave").await;
    let erin = w.login("erin").await;
    let frank = w.login("frank").await;
    for (who, tok, sees) in [
        ("dave", &dave, false),
        ("erin", &erin, true),
        ("frank", &frank, true),
    ] {
        let id = match who {
            "dave" => blocked,
            "erin" => open,
            _ => music_only,
        };
        let paths = [
            format!("/Items?userId={id}&Recursive=true"),
            format!("/Items?userId={id}&Recursive=true&searchTerm=secret"),
            format!("/Items?userId={id}&Recursive=true&searchTerm=second"),
            format!("/Search/Hints?userId={id}&searchTerm=secret"),
            format!("/Search/Hints?userId={id}&searchTerm=second"),
            format!("/Shows/NextUp?userId={id}"),
            format!(
                "/Items/Latest?userId={id}&Limit=50&ParentId={}",
                w.lib_private
            ),
        ];
        let all = body(&w, tok, &paths[0]).await;
        assert_eq!(all.contains(&secret), sees, "{who} browse unrated movie");
        assert!(all.contains(&ep2), "{who} browse unrated episode");
        // rated items stay visible for everybody
        assert!(
            all.contains(&movie) && all.contains(&ep1),
            "{who} rated items"
        );
        assert_eq!(
            body(&w, tok, &paths[1]).await.contains(&secret),
            sees,
            "{who} search"
        );
        assert_eq!(
            body(&w, tok, &paths[3]).await.contains(&secret),
            sees,
            "{who} hints"
        );
        assert!(
            body(&w, tok, &paths[2]).await.contains(&ep2),
            "{who} search ep"
        );
        assert!(
            body(&w, tok, &paths[4]).await.contains(&ep2),
            "{who} hints ep"
        );
        assert!(
            body(&w, tok, &paths[5]).await.contains(&ep2),
            "{who} next-up"
        );
        let latest = body(&w, tok, &paths[6]).await;
        assert_eq!(latest.contains(&secret), sees, "{who} latest: {latest}");
        // by id
        let r = w
            .send(get(&format!("/Items/{secret}?userId={id}")).token(tok))
            .await;
        assert_eq!(
            r.status,
            if sees {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            },
            "{who} by id"
        );
    }
}

/// An episode without a rating of its own counts as rated when its series (or season) is; with an
/// unrated series too it is hidden for the blocked user only.
#[tokio::test]
async fn episodes_inherit_the_rating_of_their_series() {
    let w = world();
    rate(&w);
    let blocked = user(
        &w,
        "dave",
        Policy {
            block_unrated_items: vec![UnratedItem::Series],
            ..Policy::default()
        },
    );
    let open = user(&w, "erin", Policy::default());
    let dave = w.login("dave").await;
    let erin = w.login("erin").await;
    let (ep2, series) = (w.ep2.to_string(), w.series.to_string());
    let list = |id: Id| format!("/Items?userId={id}&Recursive=true");
    // ep2 has no rating, the series has TV-14: visible for the blocked user, in a list and by id
    let all = body(&w, &dave, &list(blocked)).await;
    assert!(all.contains(&ep2) && all.contains(&series));
    let r = w
        .send(get(&format!("/Items/{}?userId={blocked}", w.ep2)).token(&dave))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // the series loses its rating too: nothing of the show is rated any more
    for id in [w.series, w.season1, w.ep1, w.ep2] {
        w.repos.set_official_rating(id, None).unwrap();
    }
    let all = body(&w, &dave, &list(blocked)).await;
    assert!(!all.contains(&ep2) && !all.contains(&series), "{all}");
    let r = w
        .send(get(&format!("/Items/{}?userId={blocked}", w.ep2)).token(&dave))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // everybody else still sees it
    assert!(body(&w, &erin, &list(open)).await.contains(&ep2));
}

#[tokio::test]
async fn the_policy_route_stores_and_reports_both_fields() {
    let w = world();
    UserRepo::set_policy(
        &w.repos,
        w.alice,
        Policy {
            is_administrator: true,
            ..Policy::default()
        },
    )
    .unwrap();
    let admin = w.login("alice").await;
    let bob = w.bob;
    let r = w
        .send(
            get(&format!("/Users/{bob}/Policy"))
                .method(Method::POST)
                .token(&admin)
                .json(
                    json!({"BlockUnratedItems": ["Movie", "Series", "Nonsense", "Movie"],
                             "RemoteClientBitrateLimit": 3_000_000}),
                ),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let u: Value = w
        .send(get(&format!("/Users/{bob}")).token(&admin))
        .await
        .json();
    assert_eq!(u["Policy"]["BlockUnratedItems"], json!(["Movie", "Series"]));
    assert_eq!(u["Policy"]["RemoteClientBitrateLimit"], 3_000_000);
    // an untouched user reports "off"
    let a: Value = w
        .send(get(&format!("/Users/{}", w.alice)).token(&admin))
        .await
        .json();
    assert_eq!(a["Policy"]["BlockUnratedItems"], json!([]));
    assert_eq!(a["Policy"]["RemoteClientBitrateLimit"], 0);
    // a POST without the fields keeps them; an empty list and 0 clear them
    let keep = w
        .send(
            get(&format!("/Users/{bob}/Policy"))
                .method(Method::POST)
                .token(&admin)
                .json(json!({"IsHidden": false})),
        )
        .await;
    assert_eq!(keep.status, StatusCode::NO_CONTENT);
    let u: Value = w
        .send(get(&format!("/Users/{bob}")).token(&admin))
        .await
        .json();
    assert_eq!(u["Policy"]["RemoteClientBitrateLimit"], 3_000_000);
    w.send(
        get(&format!("/Users/{bob}/Policy"))
            .method(Method::POST)
            .token(&admin)
            .json(json!({"BlockUnratedItems": [], "RemoteClientBitrateLimit": 0})),
    )
    .await;
    let u: Value = w
        .send(get(&format!("/Users/{bob}")).token(&admin))
        .await
        .json();
    assert_eq!(u["Policy"]["BlockUnratedItems"], json!([]));
    assert_eq!(u["Policy"]["RemoteClientBitrateLimit"], 0);
}

fn hevc_profile(uid: &str, max: Option<i64>) -> Value {
    let mut v = json!({"UserId": uid, "EnableDirectPlay": true, "EnableTranscoding": true, "DeviceProfile": {
        "Name": "t",
        "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "hevc", "AudioCodec": "aac"}],
        "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                 "VideoCodec": "hevc", "AudioCodec": "aac"}]}});
    if let Some(m) = max {
        v["MaxStreamingBitrate"] = json!(m);
    }
    v
}

/// The `VideoBitrate` of the transcode URL the client is offered.
async fn offered_bitrate(w: &World, tok: &str, peer: &str, uid: Id, max: Option<i64>) -> i64 {
    let r = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(Method::POST)
                .token(tok)
                .peer(peer)
                .json(hevc_profile(&uid.to_string(), max)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    let url = v["MediaSources"][0]["TranscodingUrl"]
        .as_str()
        .unwrap_or_else(|| panic!("{v}"));
    url.split(['?', '&'])
        .find_map(|p| p.strip_prefix("VideoBitrate="))
        .unwrap()
        .parse()
        .unwrap()
}

const REMOTE: &str = "8.8.8.8";
const LAN: &str = "192.168.1.20";

#[tokio::test]
async fn remote_session_is_capped_at_the_users_limit_and_lan_is_not() {
    let w = world_with(|c| c.with_transcoder(manager("cap")));
    let limited = user(
        &w,
        "gina",
        Policy {
            remote_client_bitrate_limit: 2_000_000,
            ..Policy::default()
        },
    );
    let free = user(&w, "hank", Policy::default());
    let gina = w.login("gina").await;
    let hank = w.login("hank").await;

    let remote = offered_bitrate(&w, &gina, REMOTE, limited, None).await;
    let lan = offered_bitrate(&w, &gina, LAN, limited, None).await;
    assert!(remote <= 2_000_000, "remote {remote}");
    assert!(lan > 2_000_000, "lan {lan}");
    // a client that asks for more is still held to the limit; one that asks for less keeps it
    assert!(offered_bitrate(&w, &gina, REMOTE, limited, Some(50_000_000)).await <= 2_000_000);
    let small = offered_bitrate(&w, &gina, REMOTE, limited, Some(1_000_000)).await;
    assert!(small < remote, "{small} {remote}");
    // nobody else is touched, remote or not
    assert_eq!(
        offered_bitrate(&w, &hank, REMOTE, free, None).await,
        lan,
        "no limit set"
    );
    // the server default holds for a person without a limit of their own, remote only
    SettingRepo::set(
        &w.repos,
        "playback.remote_bitrate_limit",
        json!(1_500_000),
        1,
    )
    .unwrap();
    assert!(offered_bitrate(&w, &hank, REMOTE, free, None).await <= 1_500_000);
    assert_eq!(offered_bitrate(&w, &hank, LAN, free, None).await, lan);
    // the person's own limit wins over the default
    let mine = offered_bitrate(&w, &gina, REMOTE, limited, None).await;
    assert_eq!(mine, remote);
}

/// A child imported from Jellyfin without "block unrated": unrated titles stay, higher ones go.
#[tokio::test]
async fn an_imported_child_sees_unrated_titles_when_jellyfin_showed_them() {
    let w = world();
    rate(&w);
    user(
        &w,
        "kid",
        Policy {
            parental_rating: Some("8".into()),
            unrated_by_list: true,
            ..Policy::default()
        },
    );
    let tok = w.login("kid").await;
    let all = body(&w, &tok, "/Items?recursive=true&limit=1000").await;
    assert!(all.contains(&w.secret_movie.to_string()), "unrated movie");
    assert!(all.contains(&w.movie.to_string()), "PG movie");
    assert!(!all.contains(&w.ep1.to_string()), "TV-14 episode");
    assert!(!all.contains(&w.ep2.to_string()), "inherits TV-14");
    let me = body(&w, &tok, "/Users/Me").await;
    let me: Value = serde_json::from_str(&me).unwrap();
    assert_eq!(me["Policy"]["BlockUnratedItems"], json!([]));
}
