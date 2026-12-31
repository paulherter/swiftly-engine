//! Contract with the Jellyfin Kotlin SDK (Findroid, Jellyfin for Android TV, Streamyfin's SDK):
//! every field the SDK REQUIRES (Kotlin property without `?` or default) is in our answers.
//! A missing one makes the SDK throw while parsing, which the apps show as "Unknown error" (the
//! sign-in of Findroid failed on `Configuration.SubtitleMode`). The required-field lists
//! live in `common/sdk.rs`, copied from the SDK models:
//! github.com/jellyfin/jellyfin-sdk-kotlin, `jellyfin-model/src/commonMain/kotlin-generated/`
//! `org/jellyfin/sdk/model/api/`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::sdk::{self, require, require_item, require_page, require_user};
use common::{get, world};
use serde_json::{Value, json};

async fn ok(w: &common::World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()
}

#[tokio::test]
async fn answers_carry_every_field_the_kotlin_sdk_requires() {
    let w = world();

    // Sign-in (password and a second client): UserDto with Configuration and Policy, SessionInfo.
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let auth = r.json();
    require(&auth, "AuthenticateByName", &["AccessToken", "ServerId"]);
    require_user(&auth["User"], "AuthenticateByName.User");
    require(
        &auth["SessionInfo"],
        "AuthenticateByName.SessionInfo",
        sdk::SESSION_INFO,
    );
    let t = auth["AccessToken"].as_str().unwrap().to_owned();
    let uid = auth["User"]["Id"].as_str().unwrap().to_owned();

    // Users.
    require_user(&ok(&w, &t, &format!("/Users/{uid}")).await, "Users/{id}");
    require_user(&ok(&w, &t, "/Users/Me").await, "Users/Me");

    // Sessions.
    let sessions = ok(&w, &t, "/Sessions").await;
    assert!(!sessions.as_array().unwrap().is_empty());
    for s in sessions.as_array().unwrap() {
        require(s, "Sessions", sdk::SESSION_INFO);
    }

    // System.
    let public = w.send(get("/System/Info/Public")).await.json();
    require(&public, "System/Info/Public", &[]);
    let info = ok(&w, &t, "/System/Info").await;
    require(&info, "System/Info", sdk::SYSTEM_INFO);
    // Jellyfin Web walks through it and leaves its playback settings half filled without it.
    assert!(info["CastReceiverApplications"].is_array());

    // Items: a movie, an episode, a page of both, with the fields apps ask for.
    let fields = "Fields=MediaSources,MediaStreams,Chapters,People,Overview,Genres,Studios,Path";
    for (what, id) in [("movie", w.movie), ("episode", w.ep1)] {
        let item = ok(&w, &t, &format!("/Items/{id}?{fields}")).await;
        require_item(&item, what);
        let item = ok(&w, &t, &format!("/Users/{uid}/Items/{id}")).await;
        require_item(&item, &format!("Users/{{id}}/Items/{what}"));
    }
    let page = ok(
        &w,
        &t,
        &format!("/Items?Recursive=true&{fields}&EnableUserData=true"),
    )
    .await;
    assert!(page["Items"].as_array().unwrap().len() >= 3);
    require_page(&page, "Items");
    require_page(&ok(&w, &t, "/UserItems/Resume").await, "UserItems/Resume");
    require_page(&ok(&w, &t, "/Shows/NextUp").await, "Shows/NextUp");
    require_page(
        &ok(&w, &t, &format!("/Shows/{}/Episodes", w.series)).await,
        "Shows/Episodes",
    );

    // PlaybackInfo (POST with a device profile and GET).
    for method in [Method::POST, Method::GET] {
        let r = w
            .send(
                get(&format!("/Items/{}/PlaybackInfo", w.movie))
                    .method(method)
                    .token(&t)
                    .json(json!({"UserId": uid, "DeviceProfile": {"Name": "x"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let pb = r.json();
        require(&pb, "PlaybackInfo", sdk::PLAYBACK_INFO);
        let sources = pb["MediaSources"].as_array().unwrap();
        assert!(!sources.is_empty());
        for s in sources {
            sdk::require_source(s, "PlaybackInfo.MediaSources");
        }
    }

    // Quick Connect and display preferences.
    let r = w
        .send(get("/QuickConnect/Initiate").method(Method::POST).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    require(&r.json(), "QuickConnect/Initiate", sdk::QUICK_CONNECT);
    let dp = ok(
        &w,
        &t,
        &format!("/DisplayPreferences/usersettings?userId={uid}&client=emby"),
    )
    .await;
    require(&dp, "DisplayPreferences", sdk::DISPLAY_PREFERENCES);
}

/// The two types the answers build from smaller parts: chapters and people always carry their
/// required fields, whatever the item had.
#[test]
fn chapter_and_user_types_fill_required_fields_when_the_data_has_none() {
    let c: swiftly_proto::media::ChapterInfo =
        serde_json::from_value(json!({"StartPositionTicks": 0})).unwrap();
    require(
        &serde_json::to_value(c).unwrap(),
        "ChapterInfo",
        sdk::CHAPTER_INFO,
    );
    // A stored user configuration without the newer keys still answers with every key.
    let c: swiftly_proto::auth::UserConfiguration = serde_json::from_value(json!({})).unwrap();
    require(
        &serde_json::to_value(c).unwrap(),
        "UserConfiguration",
        sdk::USER_CONFIGURATION,
    );
    let m: swiftly_proto::media::MediaStream =
        serde_json::from_value(json!({"Index": 0, "Type": "Video"})).unwrap();
    require(
        &serde_json::to_value(m).unwrap(),
        "MediaStream",
        sdk::MEDIA_STREAM,
    );
}

/// Streamyfin asks for its plugin's config; a Jellyfin without that plugin answers 404 (an
/// unknown route), and so do we, without a warning in the log.
#[tokio::test]
async fn streamyfin_plugin_route_is_a_plain_404() {
    let w = world();
    let t = w.login("alice").await;
    let r = w.send(get("/Streamyfin/config").token(&t)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
