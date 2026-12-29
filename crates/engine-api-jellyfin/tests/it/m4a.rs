//! M4a: user data, sessions, keys and accounts over the Jellyfin routes (in-process).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_auth::hash_password;
use engine_domain::*;
use serde_json::{Value, json};

const OTHER_DEVICE: &str =
    r#"MediaBrowser Client="Other", Device="Tablet", DeviceId="dev-2", Version="1""#;

fn post(uri: &str) -> Req<'static> {
    get(uri).method(Method::POST)
}

fn delete(uri: &str) -> Req<'static> {
    get(uri).method(Method::DELETE)
}

fn on_device2(uri: &str) -> Req<'static> {
    Req {
        headers: vec![("authorization", OTHER_DEVICE.into())],
        ..get(uri)
    }
}

fn make_admin(w: &World) -> Id {
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "admin".into(),
            password_hash: Some(hash_password("secret-pass").unwrap()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap()
    .id
}

async fn ok(w: &World, r: Req<'_>) -> Value {
    let res = w.send(r).await;
    assert!(res.status.is_success(), "status {}", res.status);
    res.json()
}

#[tokio::test]
async fn played_cascades_through_series_and_unplayed_counts() {
    let w = world();
    let t = w.login("alice").await;
    let s = w.series;
    let before = ok(&w, get(&format!("/Items/{s}")).token(&t)).await;
    assert_eq!(before["UserData"]["UnplayedItemCount"], 2);
    let d = ok(&w, post(&format!("/UserPlayedItems/{s}")).token(&t)).await;
    assert_eq!(
        (d["Played"].clone(), d["UnplayedItemCount"].clone()),
        (json!(true), json!(0))
    );
    for ep in [w.ep1, w.ep2] {
        let e = ok(&w, get(&format!("/Items/{ep}")).token(&t)).await;
        assert_eq!(e["UserData"]["Played"], true);
        assert!(e["UserData"]["PlayCount"].as_i64().unwrap() >= 1);
    }
    // the legacy route, one episode back to unplayed: the series counts 1 again
    let alice = w.alice;
    let d = ok(
        &w,
        delete(&format!("/Users/{alice}/PlayedItems/{}", w.ep1)).token(&t),
    )
    .await;
    assert_eq!(d["Played"], false);
    let s1 = ok(&w, get(&format!("/Items/{s}")).token(&t)).await;
    assert_eq!(s1["UserData"]["UnplayedItemCount"], 1);
    assert_eq!(s1["UserData"]["Played"], false);
}

/// A series can have a played mark of its own, taken over from another server although nobody watched it.
#[tokio::test]
async fn a_played_mark_of_the_series_itself_says_nothing_and_can_be_removed() {
    let w = world();
    let t = w.login("alice").await;
    let s = w.series;
    let key = ItemRepo::by_id(&w.repos, s).unwrap().unwrap().content_key;
    let mut own = UserItemData::new(w.alice, key.clone(), 1);
    own.played = true;
    own.play_count = 1;
    own.is_favorite = true;
    own.last_played_at = Some(1);
    UserItemDataRepo::set(&w.repos, own).unwrap();
    let one = ok(&w, get(&format!("/Items/{s}")).token(&t)).await;
    assert_eq!(one["UserData"]["Played"], false);
    assert_eq!(one["UserData"]["UnplayedItemCount"], 2);
    assert_eq!(one["UserData"]["IsFavorite"], true);
    let list = ok(
        &w,
        get("/Items?recursive=true&includeItemTypes=Series").token(&t),
    )
    .await;
    let rows = list["Items"].as_array().unwrap();
    let row = rows.iter().find(|i| i["Id"] == one["Id"]).unwrap();
    assert_eq!(row["UserData"]["Played"], false);

    // "Not watched" takes the mark itself away, the heart stays.
    ok(&w, delete(&format!("/UserPlayedItems/{s}")).token(&t)).await;
    let d = UserItemDataRepo::get(&w.repos, w.alice, &key)
        .unwrap()
        .unwrap();
    assert_eq!((d.played, d.play_count, d.last_played_at), (false, 0, None));
    assert!(d.is_favorite);

    // With every episode watched the series is, also with a row of its own.
    for ep in [w.ep1, w.ep2] {
        ok(&w, post(&format!("/UserPlayedItems/{ep}")).token(&t)).await;
    }
    let one = ok(&w, get(&format!("/Items/{s}")).token(&t)).await;
    assert_eq!(one["UserData"]["Played"], true);
}

/// A long page counts every series, not only the first ones.
#[tokio::test]
async fn sixty_watched_series_on_one_page_all_say_so() {
    let w = world();
    let mut batch = Vec::new();
    for n in 0..60 {
        let at = batch.len();
        let key = format!("long:{n}");
        for (kind, tail, parent) in [
            (ItemKind::Series, "", None),
            (ItemKind::Season, ":S1", Some(ParentRef::InBatch(at))),
            (ItemKind::Episode, ":S1E1", Some(ParentRef::InBatch(at + 1))),
        ] {
            let title = format!("Long {n:02}{tail}");
            batch.push(ItemUpsert {
                provider_ids: vec![],
                ..item(
                    w.lib_shows,
                    kind,
                    &title,
                    &format!("{key}{tail}"),
                    parent,
                    None,
                    vec![],
                )
            });
        }
        let mut d = UserItemData::new(w.alice, format!("{key}:S1E1"), 1);
        d.played = true;
        UserItemDataRepo::set(&w.repos, d).unwrap();
    }
    ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let t = w.login("alice").await;
    let list = ok(
        &w,
        get("/Items?recursive=true&includeItemTypes=Series&limit=100").token(&t),
    )
    .await;
    let rows: Vec<&Value> = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["Name"].as_str().unwrap().starts_with("Long "))
        .collect();
    assert_eq!(rows.len(), 60);
    for r in rows {
        assert_eq!(r["UserData"]["Played"], true, "{}", r["Name"]);
        assert_eq!(r["UserData"]["UnplayedItemCount"], 0, "{}", r["Name"]);
    }
}

#[tokio::test]
async fn userdata_routes_refuse_other_users_and_hidden_items() {
    let w = world();
    let bob = w.login("bob").await;
    let (alice, ep1, secret) = (w.alice, w.ep1, w.secret_movie);
    for (m, uri) in [
        (Method::POST, format!("/Users/{alice}/PlayedItems/{ep1}")),
        (
            Method::DELETE,
            format!("/Users/{alice}/FavoriteItems/{ep1}"),
        ),
        (
            Method::POST,
            format!("/Users/{alice}/Items/{ep1}/Rating?likes=true"),
        ),
        (
            Method::POST,
            format!("/UserFavoriteItems/{ep1}?userId={alice}"),
        ),
        (
            Method::POST,
            format!("/UserItems/{ep1}/UserData?userId={alice}"),
        ),
        (Method::POST, format!("/Users/{alice}/PlayingItems/{ep1}")),
    ] {
        let r = w.send(get(&uri).method(m.clone()).token(&bob)).await;
        assert_eq!(
            (r.status, r.body.len()),
            (StatusCode::FORBIDDEN, 0),
            "{m} {uri}"
        );
    }
    for uri in [
        format!("/UserPlayedItems/{secret}"),
        format!("/UserFavoriteItems/{secret}"),
        format!("/UserItems/{secret}/Rating?likes=true"),
        format!("/UserItems/{secret}/UserData"),
        format!("/PlayingItems/{secret}"),
    ] {
        let r = w.send(post(&uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
    // an administrator may act for alice
    make_admin(&w);
    let admin = w.login("admin").await;
    let r = w
        .send(post(&format!("/Users/{alice}/PlayedItems/{ep1}")).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn favorite_rating_and_raw_user_data() {
    let w = world();
    let t = w.login("alice").await;
    let m = w.movie;
    let d = ok(&w, post(&format!("/UserFavoriteItems/{m}")).token(&t)).await;
    assert_eq!(d["IsFavorite"], true);
    let d = ok(
        &w,
        post(&format!("/UserItems/{m}/Rating?likes=true")).token(&t),
    )
    .await;
    assert_eq!(d["Likes"], true);
    let d = ok(&w, delete(&format!("/UserItems/{m}/Rating")).token(&t)).await;
    assert!(d.get("Likes").is_none());
    let r = w
        .send(
            post(&format!("/UserItems/{m}/UserData"))
                .token(&t)
                .json(json!({"PlaybackPositionTicks": 600_000_000i64, "IsFavorite": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let e = ok(&w, get(&format!("/Items/{m}")).token(&t)).await;
    assert_eq!(e["UserData"]["PlaybackPositionTicks"], 600_000_000i64);
    assert_eq!(e["UserData"]["IsFavorite"], false);
    let d = ok(&w, delete(&format!("/UserFavoriteItems/{m}")).token(&t)).await;
    assert_eq!(d["IsFavorite"], false);
}

#[tokio::test]
async fn next_up_table() {
    let w = world();
    let t = w.login("alice").await;
    let (ep1, ep2, s) = (w.ep1, w.ep2, w.series);
    let next = |q: &str| {
        let uri = format!("/Shows/NextUp?seriesId={s}{q}");
        let t = t.clone();
        let w = &w;
        async move {
            let v = ok(w, get(&uri).token(&t)).await;
            v["Items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["Id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    // Jellyfin (alwaysEnableFirstEpisode): asked for one series, nothing played offers its first
    // unplayed episode, also while a later one is in progress (Streamyfin's series page).
    let first = vec![ep1.to_string().replace('-', "")];
    assert_eq!(next("").await, first, "nothing played: the first episode");
    w.send(
        post(&format!("/UserItems/{ep2}/UserData"))
            .token(&t)
            .json(json!({"PlaybackPositionTicks": 100_000_000i64})),
    )
    .await;
    assert_eq!(next("").await, first, "E2 in progress, none played: E1");
    assert_eq!(next("&enableResumable=false").await, first);
    w.send(
        post(&format!("/UserItems/{ep2}/UserData"))
            .token(&t)
            .json(json!({"PlaybackPositionTicks": 0})),
    )
    .await;
    w.send(post(&format!("/UserPlayedItems/{ep1}")).token(&t))
        .await;
    assert_eq!(next("").await, vec![ep2.to_string().replace('-', "")]);
    // in progress: offered by default, hidden with enableResumable=false
    w.send(
        post(&format!("/UserItems/{ep2}/UserData"))
            .token(&t)
            .json(json!({"PlaybackPositionTicks": 100_000_000i64})),
    )
    .await;
    assert_eq!(next("").await.len(), 1);
    assert!(next("&enableResumable=false").await.is_empty());
    // the last episode played: nothing after it
    w.send(post(&format!("/UserPlayedItems/{ep2}")).token(&t))
        .await;
    assert!(next("").await.is_empty());
    // only the last one played (not the first): still nothing after the last
    w.send(delete(&format!("/UserPlayedItems/{ep1}")).token(&t))
        .await;
    assert!(next("").await.is_empty());
}

#[tokio::test]
async fn latest_groups_new_episodes_into_their_series() {
    let w = world();
    let t = w.login("alice").await;
    let v = ok(
        &w,
        get(&format!("/Items/Latest?ParentId={}", w.lib_shows)).token(&t),
    )
    .await;
    let items = v.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["Type"], "Series");
    let v = ok(
        &w,
        get(&format!(
            "/Items/Latest?ParentId={}&GroupItems=false",
            w.lib_shows
        ))
        .token(&t),
    )
    .await;
    assert!(v.as_array().unwrap().iter().all(|i| i["Type"] == "Episode"));
}

#[tokio::test]
async fn sessions_follow_the_playing_reports() {
    let w = world();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    make_admin(&w);
    let admin = w.login("admin").await;
    let m = w.movie;
    let r = w
        .send(post("/Sessions/Playing").token(&alice).json(json!({
            "ItemId": m, "PositionTicks": 50_000_000i64, "PlayMethod": "DirectPlay", "CanSeek": true,
        })))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let mine = ok(&w, get("/Sessions").token(&alice)).await;
    let mine = mine.as_array().unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["UserName"], "alice");
    assert_eq!(mine[0]["PlayState"]["PlayMethod"], "DirectPlay");
    assert_eq!(mine[0]["PlayState"]["PositionTicks"], 50_000_000i64);
    assert!(mine[0]["NowPlayingItem"]["Id"].is_string());
    assert!(mine[0].get("TranscodingInfo").is_none());
    // bob sees only himself, the administrator sees everybody
    let b = ok(&w, get("/Sessions").token(&bob)).await;
    assert!(b.as_array().unwrap().iter().all(|s| s["UserName"] == "bob"));
    let all = ok(&w, get("/Sessions").token(&admin)).await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    for caps in ["/Sessions/Capabilities", "/Sessions/Capabilities/Full"] {
        let r = w.send(post(caps).token(&alice).json(json!({}))).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{caps}");
    }
    w.send(
        post("/Sessions/Playing/Stopped")
            .token(&alice)
            .json(json!({"ItemId": m, "PositionTicks": 70_000_000i64})),
    )
    .await;
    let after = ok(&w, get("/Sessions").token(&alice)).await;
    assert!(after[0].get("NowPlayingItem").is_none());
    let events = PlayEventRepo::recent(&w.repos, 10).unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert!(
        kinds.contains(&"start") && kinds.contains(&"stop"),
        "{kinds:?}"
    );
    let stop = events.iter().find(|e| e.kind == "stop").unwrap();
    assert_eq!(
        (stop.method.as_str(), stop.client.as_str()),
        ("DirectPlay", "Swiftly")
    );
}

#[tokio::test]
async fn the_late_stop_of_the_last_title_leaves_the_one_that_plays() {
    let w = world();
    let alice = w.login("alice").await;
    let report = async |path: &str, item: Id| {
        let body = json!({"ItemId": item, "PositionTicks": 50_000_000i64});
        let r = w.send(post(path).token(&alice).json(body)).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    report("/Sessions/Playing", w.ep1).await;
    // The next episode starts before the player says that the last one ended.
    report("/Sessions/Playing", w.ep2).await;
    report("/Sessions/Playing/Stopped", w.ep1).await;
    let playing = ok(&w, get("/Sessions").token(&alice)).await;
    assert_eq!(playing[0]["NowPlayingItem"]["Id"], w.ep2.to_string());
    report("/Sessions/Playing/Stopped", w.ep2).await;
    let after = ok(&w, get("/Sessions").token(&alice)).await;
    assert!(after[0].get("NowPlayingItem").is_none());
}

#[tokio::test]
async fn api_keys_are_admin_only_shown_once_and_revocable() {
    let w = world();
    let alice = w.login("alice").await;
    assert_eq!(
        w.send(get("/Auth/Keys").token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(post("/Auth/Keys?app=Seerr").token(&alice))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    make_admin(&w);
    let admin = w.login("admin").await;
    let made = ok(&w, post("/Auth/Keys?app=Seerr").token(&admin)).await;
    let key = made["AccessToken"].as_str().unwrap().to_owned();
    assert!(key.len() >= 32);
    let list = ok(&w, get("/Auth/Keys").token(&admin)).await;
    assert_eq!(list["Items"][0]["AppName"], "Seerr");
    // Seerr creates its key and lists it right after (as Jellyfin does): the key shows for a short time.
    assert_eq!(list["Items"][0]["AccessToken"], key.as_str());
    // the key works as an administrator, until it is deleted
    assert_eq!(
        w.send(get("/Sessions").token(&key)).await.status,
        StatusCode::OK
    );
    let r = w
        .send(delete(&format!("/Auth/Keys/{key}")).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get("/Sessions").token(&key)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(delete("/Auth/Keys/nope").token(&admin)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn password_change_signs_out_the_other_devices() {
    let w = world();
    let t1 = w.login("alice").await;
    let res = w
        .send(
            on_device2("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "secret-pass"})),
        )
        .await;
    let t2 = res.json()["AccessToken"].as_str().unwrap().to_owned();
    let alice = w.alice;
    let uri = format!("/Users/{alice}/Password");
    let bad = w
        .send(
            post(&uri)
                .token(&t1)
                .json(json!({"CurrentPw": "wrong", "NewPw": "new-secret-1"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/Users/Me").token(&t2)).await.status,
        StatusCode::OK
    );
    let r = w
        .send(
            post(&uri)
                .token(&t1)
                .json(json!({"CurrentPw": "secret-pass", "NewPw": "new-secret-1"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get("/Users/Me").token(&t2)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(get("/Users/Me").token(&t1)).await.status,
        StatusCode::OK
    );
    // another user cannot change it
    let bob = w.login("bob").await;
    let r = w
        .send(post(&uri).token(&bob).json(json!({"NewPw": "x-hijack-1"})))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let again = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "new-secret-1"})),
        )
        .await;
    assert_eq!(again.status, StatusCode::OK);
}

#[tokio::test]
async fn pin_login_is_local_only_locks_after_five_and_cannot_approve_quick_connect() {
    let w = world();
    let t = w.login("alice").await;
    let alice = w.alice;
    let r = w
        .send(
            post(&format!("/Users/{alice}/EasyPassword"))
                .token(&t)
                .json(json!({"NewPw": "12ab", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "a PIN is digits only");
    let r = w
        .send(
            post(&format!("/Users/{alice}/EasyPassword"))
                .token(&t)
                .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let by_name = |pin: &str, peer: &str| {
        on_device2("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": pin}))
            .peer(peer)
    };
    // REMOTE: the PIN is no password
    assert_eq!(
        w.send(by_name("4711", "203.0.113.9")).await.status,
        StatusCode::UNAUTHORIZED
    );
    // LOCAL: it signs in
    let ok_login = w.send(by_name("4711", "192.168.1.5")).await;
    assert_eq!(ok_login.status, StatusCode::OK);
    let pin_token = ok_login.json()["AccessToken"].as_str().unwrap().to_owned();
    // a PIN session cannot approve a Quick Connect code, a password session can
    let qc = ok(&w, get("/QuickConnect/Initiate").method(Method::POST)).await;
    let code = qc["Code"].as_str().unwrap().to_owned();
    let denied = w
        .send(post(&format!("/QuickConnect/Authorize?code={code}")).token(&pin_token))
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let approved = w
        .send(post(&format!("/QuickConnect/Authorize?code={code}")).token(&t))
        .await;
    assert_eq!(approved.status, StatusCode::OK);
    // five wrong PINs lock it, even for LOCAL, and the right one is refused meanwhile
    for _ in 0..5 {
        assert_eq!(
            w.send(by_name("0000", "192.168.1.5")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let locked = w.send(by_name("4711", "192.168.1.5")).await;
    assert_eq!(locked.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(locked.headers.get("retry-after").is_some());
    // after the lock the PIN works again
    w.clock
        .fetch_add(16 * 60_000, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        w.send(by_name("4711", "192.168.1.5")).await.status,
        StatusCode::OK
    );
}

/// Five wrong PINs while the clock ran ten years ahead: once it is right again the lock lasts as long
/// as every other one, and it is not lifted either.
#[tokio::test]
async fn a_pin_lock_from_a_clock_that_ran_ahead_ends_after_its_usual_time() {
    use std::sync::atomic::Ordering::SeqCst;
    let w = world();
    let t = w.login("alice").await;
    let set_pin = post(&format!("/Users/{}/EasyPassword", w.alice))
        .token(&t)
        .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"}));
    assert_eq!(w.send(set_pin).await.status, StatusCode::NO_CONTENT);
    let sign_in = |pin: &str| {
        on_device2("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": pin}))
            .peer("192.168.1.5")
    };
    let right_time = w.clock.load(SeqCst);
    w.clock.store(right_time + 3650 * 86_400_000, SeqCst);
    for _ in 0..5 {
        assert_eq!(
            w.send(sign_in("0000")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    w.clock.store(right_time, SeqCst);
    assert_eq!(
        w.send(sign_in("4711")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    w.clock.fetch_add(14 * 60_000, SeqCst);
    assert_eq!(
        w.send(sign_in("4711")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    w.clock.fetch_add(2 * 60_000, SeqCst);
    assert_eq!(w.send(sign_in("4711")).await.status, StatusCode::OK);
}

#[tokio::test]
async fn admin_manages_users_policy_and_devices() {
    let w = world();
    let alice = w.login("alice").await;
    let r = w
        .send(
            post("/Users/New")
                .token(&alice)
                .json(json!({"Name": "eve", "Password": "pw-123456"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/Devices").token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
    let admin_id = make_admin(&w);
    let admin = w.login("admin").await;
    let made = ok(
        &w,
        post("/Users/New")
            .token(&admin)
            .json(json!({"Name": "carol", "Password": "pw-123456"})),
    )
    .await;
    let carol = made["Id"].as_str().unwrap().to_owned();
    let login = |pw: &str| {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "carol", "Pw": pw}))
    };
    assert_eq!(w.send(login("pw-123456")).await.status, StatusCode::OK);
    let mut policy = made["Policy"].clone();
    policy["IsDisabled"] = json!(true);
    let r = w
        .send(
            post(&format!("/Users/{carol}/Policy"))
                .token(&admin)
                .json(policy),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(login("pw-123456")).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = w
        .send(
            post(&format!("/Users/{carol}/Configuration"))
                .token(&admin)
                .json(json!({"SubtitleMode": "Always"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let devices = ok(&w, get("/Devices").token(&admin)).await;
    assert!(
        devices["Items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["Id"] == "dev-1")
    );
    // the last administrator can be neither demoted, disabled nor deleted
    let r = w
        .send(
            post(&format!("/Users/{admin_id}/Policy"))
                .token(&admin)
                .json(json!({"IsAdministrator": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(delete(&format!("/Users/{admin_id}")).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(delete(&format!("/Users/{carol}")).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get(&format!("/Users/{carol}")).token(&admin))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let r = w.send(delete("/Devices?id=dev-1").token(&admin)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get("/Users/Me").token(&alice)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn forward_headers_count_only_from_a_trusted_proxy() {
    let w = world();
    let public = |peer: &str, xff: &str| {
        let r = get("/Users/Public")
            .header("x-forwarded-for", xff)
            .peer(peer);
        Req {
            headers: vec![("x-forwarded-for", xff.into())],
            ..r
        }
    };
    let count = |v: Value| v.as_array().unwrap().len();
    // loopback is trusted: the forwarded client decides
    assert!(count(ok(&w, public("127.0.0.1", "192.168.1.5")).await) > 0);
    assert_eq!(count(ok(&w, public("127.0.0.1", "203.0.113.7")).await), 0);
    // a public source cannot claim a private client
    assert_eq!(count(ok(&w, public("203.0.113.9", "192.168.1.5")).await), 0);
    // a private source without trust (an unlisted reverse proxy) hides the real client: REMOTE
    assert_eq!(count(ok(&w, public("192.168.1.9", "203.0.113.7")).await), 0);
    // the same private source without any forward header is a LAN client: LOCAL
    assert!(count(ok(&w, get("/Users/Public").peer("192.168.1.9")).await) > 0);
}

#[tokio::test]
async fn home_collects_resume_next_up_and_latest() {
    let w = world();
    let t = w.login("alice").await;
    w.send(post(&format!("/UserPlayedItems/{}", w.ep1)).token(&t))
        .await;
    w.send(
        post(&format!("/UserItems/{}/UserData", w.movie))
            .token(&t)
            .json(json!({"PlaybackPositionTicks": 600_000_000i64})),
    )
    .await;
    let s = w.core.authenticate(&t, None).unwrap();
    let home = w.core.home(&s, 10).unwrap();
    assert!(home.continue_watching.iter().any(|v| v.row.id == w.movie));
    assert_eq!(home.next_up.len(), 1);
    assert_eq!(home.next_up[0].row.id, w.ep2);
    assert!(!home.latest.is_empty());
}

#[tokio::test]
async fn admin_passwords_need_8_characters_and_cannot_be_reset() {
    let w = world();
    let admin_id = make_admin(&w);
    let admin = w.login("admin").await;
    let (alice, bob) = (w.alice, w.bob);
    // own password: too short -> 400; reset of your own account -> 403
    let r = w
        .send(
            post(&format!("/Users/{admin_id}/Password"))
                .token(&admin)
                .json(json!({"CurrentPw": "secret-pass", "NewPw": "short"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(
            post(&format!("/Users/{admin_id}/Password"))
                .token(&admin)
                .json(json!({"ResetPassword": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // an admin may reset a plain user
    let r = w
        .send(
            post(&format!("/Users/{bob}/Password"))
                .token(&admin)
                .json(json!({"ResetPassword": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // promotion needs a password (bob has none now) and the policy call must not make one
    let promote = json!({"IsAdministrator": true});
    let r = w
        .send(
            post(&format!("/Users/{bob}/Policy"))
                .token(&admin)
                .json(promote.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(
            post(&format!("/Users/{alice}/Policy"))
                .token(&admin)
                .json(promote),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // alice is an admin now: no reset, no short password from another admin
    let r = w
        .send(
            post(&format!("/Users/{alice}/Password"))
                .token(&admin)
                .json(json!({"ResetPassword": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(
            post(&format!("/Users/{alice}/Password"))
                .token(&admin)
                .json(json!({"NewPw": "abc"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // a new user is never an admin without a password
    let carol = ok(
        &w,
        post("/Users/New")
            .token(&admin)
            .json(json!({"Name": "carol"})),
    )
    .await;
    let cid = carol["Id"].as_str().unwrap().to_owned();
    let r = w
        .send(
            post(&format!("/Users/{cid}/Policy"))
                .token(&admin)
                .json(json!({"IsAdministrator": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_pin_session_gets_403_on_admin_and_credential_actions() {
    let w = world();
    let admin_id = make_admin(&w);
    let admin = w.login("admin").await;
    let r = w
        .send(
            post(&format!("/Users/{admin_id}/EasyPassword"))
                .token(&admin)
                .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let login = on_device2("/Users/AuthenticateByName")
        .method(Method::POST)
        .json(json!({"Username": "admin", "Pw": "4711"}))
        .peer("192.168.1.5");
    let res = w.send(login).await;
    assert_eq!(res.status, StatusCode::OK);
    let pin = res.json()["AccessToken"].as_str().unwrap().to_owned();
    for (m, uri, body) in [
        (
            Method::POST,
            "/Users/New".to_owned(),
            json!({"Name": "x", "Password": "pw-123456"}),
        ),
        (Method::GET, "/Auth/Keys".to_owned(), json!({})),
        (Method::GET, "/Devices".to_owned(), json!({})),
        (
            Method::POST,
            format!("/Users/{admin_id}/Password"),
            json!({"CurrentPw": "secret-pass", "NewPw": "another-pass"}),
        ),
        (
            Method::POST,
            format!("/Users/{admin_id}/EasyPassword"),
            json!({"NewPw": "0000", "CurrentPw": "secret-pass"}),
        ),
        (Method::DELETE, format!("/Users/{}", w.bob), json!({})),
    ] {
        let r = w
            .send(get(&uri).method(m.clone()).token(&pin).json(body))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri}");
    }
    // its own user data is fine
    let r = w
        .send(post(&format!("/UserFavoriteItems/{}", w.movie)).token(&pin))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn setting_a_pin_needs_the_current_password_and_4_to_6_digits() {
    let w = world();
    let t = w.login("alice").await;
    let uri = format!("/Users/{}/EasyPassword", w.alice);
    for body in [
        json!({"NewPw": "4711"}),
        json!({"NewPw": "4711", "CurrentPw": "wrong-pass"}),
    ] {
        assert_eq!(
            w.send(post(&uri).token(&t).json(body)).await.status,
            StatusCode::FORBIDDEN
        );
    }
    for pin in ["123", "1234567"] {
        let r = w
            .send(
                post(&uri)
                    .token(&t)
                    .json(json!({"NewPw": pin, "CurrentPw": "secret-pass"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{pin}");
    }
    let r = w
        .send(
            post(&uri)
                .token(&t)
                .json(json!({"NewPw": "123456", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // wrong tries that are no 4 to 6 digit PIN never count against the lock
    let by_name = |pw: &str| {
        on_device2("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": pw}))
            .peer("192.168.1.5")
    };
    for _ in 0..6 {
        assert_eq!(
            w.send(by_name("not-a-pin-at-all")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(w.send(by_name("123456")).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_policy_change_expires_the_users_sync_cursor() {
    let w = world();
    let t = w.login("alice").await;
    make_admin(&w);
    let admin = w.login("admin").await;
    let s = w.core.authenticate(&t, None).unwrap();
    let first = w.core.sync(&s, None, 1000).unwrap();
    let r = w
        .send(
            post(&format!("/Users/{}/Policy", w.alice))
                .token(&admin)
                .json(json!({"IsHidden": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let again = w.core.sync(&s, Some(first.next), 10);
    assert!(
        matches!(again, Err(EngineError::CursorExpired)),
        "{again:?}"
    );
}

#[tokio::test]
async fn two_plain_users_see_only_their_own_sessions() {
    let w = world();
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    for t in [&a, &b] {
        let v = ok(&w, get("/Sessions").token(t)).await;
        assert_eq!(v.as_array().unwrap().len(), 1);
    }
    let v = ok(&w, get("/Sessions").token(&a)).await;
    assert_eq!(v[0]["UserName"], "alice");
    let v = ok(&w, get("/Sessions").token(&b)).await;
    assert_eq!(v[0]["UserName"], "bob");
}

#[tokio::test]
async fn play_events_are_rate_limited_and_the_method_is_an_enum() {
    let w = world();
    let t = w.login("alice").await;
    for method in ["DirectPlay", "<script>x</script>"] {
        w.send(
            post("/Sessions/Playing")
                .token(&t)
                .json(json!({"ItemId": w.movie, "PlayMethod": method})),
        )
        .await;
    }
    let events = PlayEventRepo::recent(&w.repos, 10).unwrap();
    assert_eq!(
        events.iter().filter(|e| e.kind == "start").count(),
        1,
        "one start per 2 s"
    );
    assert!(
        events
            .iter()
            .all(|e| ["", "DirectPlay", "DirectStream", "Transcode"].contains(&e.method.as_str()))
    );
    w.clock
        .fetch_add(3_000, std::sync::atomic::Ordering::SeqCst);
    w.send(post("/PlayingItems/".to_owned().as_str()).token(&t))
        .await;
    w.send(post(&format!("/PlayingItems/{}?playMethod=Bogus", w.movie)).token(&t))
        .await;
    let events = PlayEventRepo::recent(&w.repos, 10).unwrap();
    assert!(
        events
            .iter()
            .all(|e| ["", "DirectPlay", "DirectStream", "Transcode"].contains(&e.method.as_str()))
    );
}

#[tokio::test]
async fn api_key_use_is_recorded_at_most_once_a_minute() {
    let w = world();
    make_admin(&w);
    let admin = w.login("admin").await;
    let key = ok(&w, post("/Auth/Keys?app=Seerr").token(&admin)).await["AccessToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        ApiKeyRepo::list(&w.repos).unwrap()[0]
            .last_used_at
            .is_none()
    );
    w.send(get("/Sessions").token(&key)).await;
    let first = ApiKeyRepo::list(&w.repos).unwrap()[0]
        .last_used_at
        .expect("set on use");
    w.clock
        .fetch_add(10_000, std::sync::atomic::Ordering::SeqCst);
    w.send(get("/Sessions").token(&key)).await;
    assert_eq!(
        ApiKeyRepo::list(&w.repos).unwrap()[0].last_used_at,
        Some(first)
    );
    w.clock
        .fetch_add(70_000, std::sync::atomic::Ordering::SeqCst);
    w.send(get("/Sessions").token(&key)).await;
    assert!(ApiKeyRepo::list(&w.repos).unwrap()[0].last_used_at.unwrap() > first);
}

#[tokio::test]
async fn pin_session_may_use_its_own_display_preferences_only() {
    let w = world();
    let t = w.login("alice").await;
    let alice = w.alice;
    let r = w
        .send(
            post(&format!("/Users/{alice}/EasyPassword"))
                .token(&t)
                .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let login = w
        .send(
            on_device2("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "4711"}))
                .peer("192.168.1.5"),
        )
        .await;
    assert_eq!(login.status, StatusCode::OK);
    let pin = login.json()["AccessToken"].as_str().unwrap().to_owned();
    let qs = format!("userId={alice}&client=swiftly");
    let r = w
        .send(
            post(&format!("/DisplayPreferences/home?{qs}"))
                .token(&pin)
                .json(json!({"SortBy": "Name"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = w
        .send(get(&format!("/DisplayPreferences/home?{qs}")).token(&pin))
        .await
        .json();
    assert_eq!(d["SortBy"], "Name");
    // another user's: still refused
    let r = w
        .send(
            get(&format!(
                "/DisplayPreferences/home?userId={}&client=swiftly",
                w.bob
            ))
            .token(&pin),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}
