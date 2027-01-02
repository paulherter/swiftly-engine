//! `/me/settings`, `/me/password`, `/me/avatar`: own data only, Jellyfin configuration fields.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::json;

#[tokio::test]
async fn settings_default_then_partial_update_in_the_jellyfin_fields() {
    let w = world();
    let t = w.login("alice").await;
    let r = w.send(get("/me/settings").token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["subtitleMode"], "Default");
    assert_eq!(v["language"], "auto");
    assert_eq!(v["enableNextEpisodeAutoPlay"], true);
    assert_eq!(
        v["autoSkipIntro"], false,
        "automatic intro skip is off by default"
    );

    let put = w
        .send(
            get("/me/settings")
                .method(Method::PUT)
                .token(&t)
                .json(json!({
                    "subtitleMode": "Smart", "subtitleLanguagePreference": "DE", "audioLanguagePreference": "eng",
                    "enableNextEpisodeAutoPlay": true, "autoSkipIntro": true, "rememberAudioSelections": true, "rememberSubtitleSelections": true,
                    "language": "en"
                })),
        )
        .await;
    assert_eq!(put.status, StatusCode::OK, "{:?}", put.json());
    let v = put.json();
    assert_eq!(v["subtitleMode"], "Smart");
    assert_eq!(v["subtitleLanguagePreference"], "de");
    assert_eq!(v["audioLanguagePreference"], "eng");
    assert_eq!(v["language"], "en");
    assert_eq!(v["autoSkipIntro"], true);

    // The Jellyfin side reads the same fields under their standard names.
    let cfg = engine_domain::UserRepo::get(&w.repos, w.alice)
        .unwrap()
        .unwrap()
        .config;
    assert_eq!(cfg["SubtitleMode"], "Smart");
    assert_eq!(cfg["SubtitleLanguagePreference"], "de");
    assert_eq!(cfg["AudioLanguagePreference"], "eng");
    assert_eq!(cfg["EnableNextEpisodeAutoPlay"], true);
    assert_eq!(cfg["RememberAudioSelections"], true);
    assert_eq!(cfg["RememberSubtitleSelections"], true);

    // A partial body leaves the rest alone; an empty language clears it.
    let again = w
        .send(
            get("/me/settings")
                .method(Method::PUT)
                .token(&t)
                .json(json!({"subtitleLanguagePreference": "", "rememberAudioSelections": false})),
        )
        .await
        .json();
    assert!(again["subtitleLanguagePreference"].is_null());
    assert_eq!(again["rememberAudioSelections"], false);
    assert_eq!(again["subtitleMode"], "Smart");
}

#[tokio::test]
async fn settings_refuse_bad_values_and_stay_per_user() {
    let w = world();
    let a = w.login("alice").await;
    let b = w.login("bob").await;
    for bad in [
        json!({"subtitleMode": "Loud"}),
        json!({"subtitleLanguagePreference": "not a code!"}),
        json!({"language": "fr"}),
        json!({"userId": "x"}),
        json!({"enableNextEpisodeAutoPlay": "yes"}),
    ] {
        let r = w
            .send(get("/me/settings").method(Method::PUT).token(&a).json(bad))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.json());
    }
    w.send(
        get("/me/settings")
            .method(Method::PUT)
            .token(&a)
            .json(json!({"subtitleMode": "Always"})),
    )
    .await;
    let other = w.send(get("/me/settings").token(&b)).await.json();
    assert_eq!(other["subtitleMode"], "Default");
    assert_eq!(
        w.send(get("/me/settings")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn password_change_needs_the_current_password() {
    let w = world();
    let t = w.login("alice").await;
    let change = |current: &str, new: &str| {
        get("/me/password")
            .method(Method::POST)
            .token(&t)
            .json(json!({"current": current, "new": new}))
    };
    let wrong = w.send(change("not-it", "another long secret")).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let short = w.send(change("secret-pass", "x")).await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);
    let ok = w.send(change("secret-pass", "another long secret")).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);

    let login = |pw: &str| {
        get("/auth/login")
            .method(Method::POST)
            .json(json!({"username": "alice", "password": pw, "deviceId": "dev-9"}))
    };
    assert_eq!(
        w.send(login("secret-pass")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(login("another long secret")).await.status,
        StatusCode::OK
    );
    // No way to name another user: the body takes no id.
    let r = w
        .send(
            get("/me/password")
                .method(Method::POST)
                .token(&t)
                .json(json!({"userId": "x", "current": "a", "new": "b"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn avatar_routes_answer_not_found_while_avatars_are_off() {
    let w = world();
    let t = w.login("alice").await;
    let del = w
        .send(get("/me/avatar").method(Method::DELETE).token(&t))
        .await;
    assert_eq!(del.status, StatusCode::NOT_FOUND);
    let s = w.send(get("/me/settings").token(&t)).await.json();
    assert_eq!(s["hasAvatar"], false);
}

#[tokio::test]
async fn closed_arrivals_are_kept_per_person_and_stay_out_of_the_jellyfin_configuration() {
    let w = world();
    let a = w.login("alice").await;
    let b = w.login("bob").await;
    let put =
        |body: serde_json::Value| get("/me/settings").method(Method::PUT).token(&a).json(body);
    assert_eq!(
        w.send(get("/me/settings").token(&a)).await.json()["arrivalsClosed"],
        json!([])
    );
    let ids = json!(["7f0c9a00-0000-4000-8000-000000000001", "17"]);
    let r = w.send(put(json!({"arrivalsClosed": ids}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(
        w.send(get("/me/settings").token(&a)).await.json()["arrivalsClosed"],
        ids
    );
    assert_eq!(
        w.send(get("/me/settings").token(&b)).await.json()["arrivalsClosed"],
        json!([])
    );
    let many: Vec<String> = (0..65).map(|n| n.to_string()).collect();
    for bad in [
        json!([1]),
        json!([""]),
        json!(["a b"]),
        json!(many),
        json!("17"),
    ] {
        let r = w.send(put(json!({"arrivalsClosed": bad}))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.json());
    }
    let cfg = engine_domain::UserRepo::get(&w.repos, w.alice)
        .unwrap()
        .unwrap()
        .config;
    assert_eq!(cfg[engine_core::ARRIVALS_KEY], ids);
}

#[tokio::test]
async fn arrivals_count_from_the_first_look_and_that_time_stays() {
    let w = world();
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    let since =
        async |t: &str| w.send(get("/me/settings").token(t)).await.json()["arrivalsSince"].clone();
    let put =
        |body: serde_json::Value| get("/me/settings").method(Method::PUT).token(&a).json(body);
    assert!(since(&a).await.is_null());
    let r = w.send(put(json!({"arrivalsSince": true}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let first = since(&a).await;
    assert!(first.as_i64().unwrap() > 0);
    w.clock
        .fetch_add(60_000, std::sync::atomic::Ordering::Relaxed);
    w.send(put(json!({"arrivalsSince": true}))).await;
    assert_eq!(since(&a).await, first, "the first look counts");
    assert!(since(&b).await.is_null(), "per person");
    for bad in [json!(false), json!(5), json!(null)] {
        let r = w.send(put(json!({"arrivalsSince": bad}))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn home_layout_is_stored_per_person_validated_and_resettable() {
    let w = world();
    let a = w.login("alice").await;
    let b = w.login("bob").await;
    let put = |t: &str, body: serde_json::Value| {
        get("/me/home-layout")
            .method(Method::PUT)
            .token(t)
            .json(body)
    };
    // Nothing set: an empty list means the default order.
    let r = w.send(get("/me/home-layout").token(&a)).await;
    assert_eq!(
        (r.status, r.json()),
        (StatusCode::OK, json!({"sections": []}))
    );

    let layout = json!({"sections": [
        {"id": "latest:7f0c", "hidden": false},
        {"id": "continue", "hidden": true},
        {"id": "nextUp"}
    ]});
    let r = w.send(put(&a, layout)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(
        r.json(),
        json!({"sections": [
            {"id": "latest:7f0c", "hidden": false},
            {"id": "continue", "hidden": true},
            {"id": "nextUp", "hidden": false}
        ]})
    );
    // The same list on the next read; another person is untouched.
    let again = w.send(get("/me/home-layout").token(&a)).await.json();
    assert_eq!(again["sections"][0]["id"], "latest:7f0c");
    assert_eq!(
        w.send(get("/me/home-layout").token(&b)).await.json(),
        json!({"sections": []})
    );
    // It survives a client that replaces the Jellyfin configuration.
    let cfg = engine_domain::UserRepo::get(&w.repos, w.alice)
        .unwrap()
        .unwrap()
        .config;
    assert!(cfg.get(engine_core::HOME_LAYOUT_KEY).is_some());

    // Bad lists are refused and change nothing.
    let many: Vec<_> = (0..65).map(|n| json!({"id": format!("r{n}")})).collect();
    for bad in [
        json!({"sections": [{"id": "a"}, {"id": "a"}]}),
        json!({"sections": [{"id": ""}]}),
        json!({"sections": [{"id": "has space"}]}),
        json!({"sections": [{"id": "x".repeat(65)}]}),
        json!({"sections": [{"id": "a", "hidden": "yes"}]}),
        json!({"sections": many}),
        json!({"rows": []}),
    ] {
        let r = w.send(put(&a, bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.json());
    }
    assert_eq!(
        w.send(get("/me/home-layout").token(&a)).await.json()["sections"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // Reset: back to the default, and it needs a token.
    let r = w
        .send(get("/me/home-layout").method(Method::DELETE).token(&a))
        .await;
    assert_eq!(r.json(), json!({"sections": []}));
    assert_eq!(
        w.send(get("/me/home-layout")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_subtitle_look_is_stored_per_account() {
    let w = world();
    let a = w.login("alice").await;
    let b = w.login("bob").await;
    let put = |t: &str, body: serde_json::Value| {
        get("/me/settings").method(Method::PUT).token(t).json(body)
    };
    let s = w.send(get("/me/settings").token(&a)).await.json();
    assert!(s["subtitleSize"].is_null() && s["subtitleColour"].is_null());
    assert!(s["subtitleBackground"].is_null() && s["subtitlePosition"].is_null());
    let r = w
        .send(put(
            &a,
            json!({"subtitleSize": "large", "subtitleColour": "yellow", "subtitleBackground": false, "subtitlePosition": "raised"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(v["subtitleSize"], "large");
    assert_eq!(v["subtitleColour"], "yellow");
    assert_eq!(v["subtitleBackground"], false);
    assert_eq!(v["subtitlePosition"], "raised");
    // Another account is untouched; a part of the look can change alone.
    assert!(w.send(get("/me/settings").token(&b)).await.json()["subtitleSize"].is_null());
    let v = w
        .send(put(&a, json!({"subtitleSize": "small"})))
        .await
        .json();
    assert_eq!(v["subtitleSize"], "small");
    assert_eq!(v["subtitleColour"], "yellow");
    // null puts a field back to "not set" (its stored value is gone); the others stay.
    let v = w
        .send(put(
            &a,
            json!({"subtitleSize": null, "subtitleBackground": null}),
        ))
        .await;
    assert_eq!(v.status, StatusCode::OK, "{:?}", v.json());
    let v = w.send(get("/me/settings").token(&a)).await.json();
    assert!(v["subtitleSize"].is_null() && v["subtitleBackground"].is_null());
    assert_eq!(v["subtitleColour"], "yellow");
    assert_eq!(v["subtitlePosition"], "raised");
    let all = w
        .send(put(
            &a,
            json!({"subtitleColour": null, "subtitlePosition": null}),
        ))
        .await
        .json();
    assert!(all["subtitleColour"].is_null() && all["subtitlePosition"].is_null());
    for bad in [
        json!({"subtitleSize": "huge"}),
        json!({"subtitleColour": "red"}),
        json!({"subtitleBackground": "yes"}),
        json!({"subtitlePosition": "top"}),
    ] {
        assert_eq!(w.send(put(&a, bad)).await.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn the_easy_pin_is_set_and_cleared_with_the_password() {
    let w = world();
    let t = w.login("alice").await;
    let pin = |body: serde_json::Value| get("/me/pin").method(Method::POST).token(&t).json(body);
    assert_eq!(
        w.send(get("/me/settings").token(&t)).await.json()["hasPin"],
        false
    );
    // The password is needed, the PIN is 4 to 6 digits.
    assert_eq!(
        w.send(pin(json!({"pin": "1234"}))).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(pin(json!({"pin": "1234", "current": "wrong"})))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for bad in ["123", "1234567", "12a4"] {
        assert_eq!(
            w.send(pin(json!({"pin": bad, "current": "secret-pass"})))
                .await
                .status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert_eq!(
        w.send(pin(json!({"pin": "1234", "current": "secret-pass"})))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get("/me/settings").token(&t)).await.json()["hasPin"],
        true
    );
    assert_eq!(
        w.send(pin(json!({"pin": null, "current": "secret-pass"})))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get("/me/settings").token(&t)).await.json()["hasPin"],
        false
    );
    // No way to name another user.
    assert_eq!(
        w.send(pin(json!({"userId": "x", "pin": "1234"})))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_person_sees_their_own_sign_ins_and_ends_one() {
    let w = world();
    let phone = w.login_on("alice", "phone").await;
    let tv = w.login_on("alice", "tv").await;
    let bob = w.login_on("bob", "phone").await;
    let list = async |t: &str| {
        let r = w.send(get("/me/sign-ins").token(t)).await;
        assert_eq!(r.status, StatusCode::OK);
        r.json()["signIns"].as_array().unwrap().clone()
    };
    let end = async |t: &str, id: &str| {
        w.send(
            get(&format!("/me/sign-ins/{id}"))
                .method(Method::DELETE)
                .token(t),
        )
        .await
        .status
    };
    let mine = list(&phone).await;
    assert_eq!(mine.len(), 2, "{mine:?}");
    assert_eq!(mine.iter().filter(|d| d["current"] == true).count(), 1);
    let other = mine.iter().find(|d| d["current"] == false).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Somebody else's sign-in does not exist for this person, an administrator or not.
    let his = list(&bob).await[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(end(&phone, &his).await, StatusCode::NOT_FOUND);
    assert_eq!(list(&bob).await.len(), 1);
    assert_eq!(end(&phone, &other).await, StatusCode::OK);
    let r = w.send(get("/me").token(&tv)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(list(&phone).await.len(), 1);
}

#[tokio::test]
async fn the_cards_of_the_apps_close_each_on_its_own_and_outlive_a_jellyfin_configuration() {
    let w = world();
    let a = w.login("alice").await;
    let b = w.login("bob").await;
    let put =
        |body: serde_json::Value| get("/me/settings").method(Method::PUT).token(&a).json(body);
    let r = w.send(put(json!({"playerCardClosed": true}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    // An app that sends the whole Jellyfin configuration knows nothing of the cards.
    let s = w.session(&a);
    w.core
        .set_user_config(&s, w.alice, json!({"PlayDefaultAudioTrack": true}))
        .unwrap();
    for (who, player) in [(&a, true), (&b, false)] {
        let mine = w.send(get("/me/settings").token(who)).await.json();
        assert_eq!(mine["playerCardClosed"], json!(player));
        assert_eq!(mine["musicCardClosed"], json!(false));
    }
    let r = w.send(put(json!({"musicCardClosed": "yes"}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.json());
}

/// Somebody new starts with "remember" on, for the web page and for apps that speak Jellyfin. Who was
/// here before without that key stays as it was, and what somebody set stays too.
#[tokio::test]
async fn a_new_person_remembers_and_an_old_one_stays_as_it_was() {
    use engine_domain::UserRepo;
    let w = world();
    let t = w.login("alice").await;
    let keys = ["rememberAudioSelections", "rememberSubtitleSelections"];
    let read = async || w.send(get("/me/settings").token(&t)).await.json();
    let v = read().await;
    assert!(keys.iter().all(|k| v[*k] == true), "{v}");
    let config = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().config;
    assert_eq!(config["RememberAudioSelections"], true);
    assert_eq!(config["RememberSubtitleSelections"], true);

    UserRepo::set_config(&w.repos, w.alice, json!({"SubtitleMode": "Always"})).unwrap();
    let v = read().await;
    assert!(keys.iter().all(|k| v[*k] == false), "{v}");
    UserRepo::set_config(&w.repos, w.alice, json!({"RememberAudioSelections": true})).unwrap();
    let v = read().await;
    assert_eq!((&v[keys[0]], &v[keys[1]]), (&json!(true), &json!(false)));
}
