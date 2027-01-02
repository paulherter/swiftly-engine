//! The web admin routes: administrator only, library counts, people with limits.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world, world_converting};
use engine_domain::{Id, ItemKind, ItemRepo, Provider};
use serde_json::{Value, json};

#[tokio::test]
async fn admin_routes_refuse_everybody_but_administrators() {
    let w = world();
    let bob = w.login("bob").await;
    for uri in [
        "/admin/overview",
        "/admin/libraries",
        "/admin/users",
        "/admin/server",
        "/admin/support-bundle",
    ] {
        let r = w.send(get(uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
        let r = w.send(get(uri)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri} without a token");
    }
    let r = w
        .send(
            get("/admin/users")
                .method(Method::POST)
                .token(&bob)
                .json(json!({"name": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn overview_libraries_and_users_for_an_administrator() {
    let w = world();
    let root = w.login("root").await;
    let o = w.send(get("/admin/overview").token(&root)).await;
    assert_eq!(o.status, StatusCode::OK, "{:?}", o.json());
    let v = o.json();
    assert!(v["counts"]["movies"].as_u64().unwrap() >= 1);
    assert!(v["playing"].as_array().unwrap().is_empty());

    let l = w.send(get("/admin/libraries").token(&root)).await;
    let libs = l.json();
    let libs = libs["libraries"].as_array().unwrap();
    assert!(libs.iter().any(|x| x["count"].as_u64().unwrap() >= 1));
    // Each sample carries what the tile needs: id, title and the primary image tag (null without picture).
    let mut tagged = 0;
    for x in libs {
        // Where it lies, so an unreachable folder can be named.
        let folders = x["folders"].as_array().unwrap();
        assert!(folders.iter().all(|f| f.is_string()) && !folders.is_empty());
        let ids = x["sample"].as_array().unwrap();
        let samples = x["samples"].as_array().unwrap();
        assert_eq!(ids.len(), samples.len());
        for (id, s) in ids.iter().zip(samples) {
            assert_eq!(&s["id"], id);
            assert!(s["title"].is_string());
            assert!(s.get("imageTag").is_some());
            tagged += usize::from(s["imageTag"].is_string());
        }
    }
    assert!(tagged >= 1, "a sample with a picture reports its tag");

    let u = w.send(get("/admin/users").token(&root)).await.json();
    let users = u["users"].as_array().unwrap();
    assert!(
        users
            .iter()
            .any(|x| x["name"] == "bob" && x["isAdmin"] == false)
    );
    let bob = users.iter().find(|x| x["name"] == "bob").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let r = w
        .send(
            get(&format!("/admin/users/{bob}"))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"enableTranscoding": false, "parentalRating": "PG-13"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let u = w.send(get("/admin/users").token(&root)).await.json();
    let b = u["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "bob")
        .unwrap()
        .clone();
    assert_eq!(b["enableTranscoding"], false);
    assert_eq!(b["parentalRating"], "PG-13");

    let made = w
        .send(
            get("/admin/users")
                .method(Method::POST)
                .token(&root)
                .json(json!({"name": "carla", "password": "secret-pass"})),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.json());
    let id = made.json()["id"].as_str().unwrap().to_owned();
    let u = w.send(get("/admin/users").token(&root)).await.json();
    let carla = u["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id.as_str());
    assert_eq!(carla.unwrap()["passwordMissing"], false);
    let d = w
        .send(
            get(&format!("/admin/users/{id}"))
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(d.status, StatusCode::OK);
}

#[tokio::test]
async fn api_keys_are_made_listed_and_revoked_by_an_administrator() {
    let w = world();
    let bob = w.login("bob").await;
    let r = w.send(get("/admin/api-keys").token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get("/admin/api-keys")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let root = w.login("root").await;
    let made = w
        .send(
            get("/admin/api-keys")
                .method(Method::POST)
                .token(&root)
                .json(json!({"name": "Radarr"})),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.json());
    let made = made.json();
    let key = made["key"].as_str().unwrap().to_owned();
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(key.len() >= 32);
    let list = w.send(get("/admin/api-keys").token(&root)).await.json();
    assert_eq!(list["keys"][0]["name"], "Radarr");
    assert!(
        list["keys"][0].get("key").is_none(),
        "the secret is not listed again"
    );
    let r = w.send(get("/admin/overview").token(&key)).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "the key works as an administrator"
    );
    let r = w
        .send(
            get(&format!("/admin/api-keys/{id}"))
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(get("/admin/overview").token(&key)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn transcoding_admin_routes_are_admin_only_and_patch_saves() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    for m in [Method::GET, Method::PATCH] {
        let r = w
            .send(
                get("/admin/transcoding")
                    .method(m.clone())
                    .token(&bob)
                    .json(json!({})),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m}");
        let r = w
            .send(get("/admin/transcoding").method(m.clone()).json(json!({})))
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} without a token");
    }
    // A fresh install: off, with the default limits.
    let v = w.send(get("/admin/transcoding").token(&root)).await.json();
    assert_eq!(v["enabled"], false, "{v}");
    assert_eq!(v["limits"]["maxPerUser"], 1);
    assert_eq!(v["limits"]["maxConcurrent"], 0);
    assert!(v["nowTranscoding"].as_array().unwrap().is_empty());
    let o = w.send(get("/admin/overview").token(&root)).await.json();
    assert_eq!(o["transcodingHint"], false);

    let r = w
        .send(
            get("/admin/transcoding")
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"enabled": true, "maxConcurrent": 3, "minFreeGb": 5})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = w.send(get("/admin/transcoding").token(&root)).await.json();
    assert_eq!(
        (
            v["enabled"].clone(),
            v["limits"]["maxConcurrent"].clone(),
            v["limits"]["minFreeGb"].clone()
        ),
        (json!(true), json!(3), json!(5))
    );
    // The details about the card come back as they were sent, and an empty object forgets them.
    assert_eq!(v["tuning"]["card"], json!(null));
    for (sent, decoders) in [
        (
            json!({"card": "none", "decodeOff": ["av1"], "aheadSeconds": 60}),
            json!(["av1"]),
        ),
        (json!({}), json!(null)),
    ] {
        let r = w
            .send(
                get("/admin/transcoding")
                    .method(Method::PATCH)
                    .token(&root)
                    .json(json!({"tuning": sent})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        let v = r.json();
        assert_eq!(v["tuning"]["decodeOff"], decoders);
        assert_eq!(v["tuning"]["toneMapOnCpu"], false);
    }
    // Bad input is refused and changes nothing.
    for bad in [
        json!({"tuning": {"card": "/dev/sda"}}),
        json!({"tuning": {"decodeOff": ["h264; rm"]}}),
        json!({"tuning": {"aheadSeconds": 1}}),
        json!({"tuning": {"what": 1}}),
        json!({"tuning": {"cpuPreset": "slow; x"}}),
        json!({"tuning": {"cpuCrf": 99}}),
        json!({"maxPerUser": 0}),
        json!({"maxConcurrent": 1000}),
        json!({"nope": 1}),
    ] {
        let r = w
            .send(
                get("/admin/transcoding")
                    .method(Method::PATCH)
                    .token(&root)
                    .json(bad),
            )
            .await;
        assert!(r.status.is_client_error());
    }
}

#[tokio::test]
async fn transcoding_hardware_routes_are_admin_only() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    for (m, p) in [
        (Method::GET, "/admin/transcoding/hardware"),
        (Method::POST, "/admin/transcoding/hardware/test"),
    ] {
        let r = w
            .send(get(p).method(m.clone()).token(&bob).json(json!({})))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}");
        let r = w.send(get(p).method(m.clone()).json(json!({}))).await;
        assert_eq!(
            r.status,
            StatusCode::UNAUTHORIZED,
            "{m} {p} without a token"
        );
    }
    // No ffmpeg in the test world: the page says so, the test refuses with a clear 4xx.
    let v = w
        .send(get("/admin/transcoding/hardware").token(&root))
        .await
        .json();
    assert_eq!(
        (v["available"].clone(), v["testing"].clone()),
        (json!(false), json!(false)),
        "{v}"
    );
    assert!(v["report"].is_null());
    let r = w
        .send(
            get("/admin/transcoding/hardware/test")
                .method(Method::POST)
                .token(&root)
                .json(json!({})),
        )
        .await;
    assert!(r.status.is_client_error(), "{:?}", r.status);
}

#[tokio::test]
async fn server_info_support_bundle_and_library_access() {
    let w = world();
    let root = w.login("root").await;

    let s = w
        .send(
            get("/admin/server")
                .token(&root)
                .header("host", "nas.local:8096"),
        )
        .await
        .json();
    assert_eq!(s["version"], "0");
    assert_eq!(s["port"], 8096);
    assert_eq!(s["proxy"]["seen"], false);
    let p = w
        .send(
            get("/admin/server")
                .token(&root)
                .header("x-forwarded-for", "10.0.0.2"),
        )
        .await
        .json();
    assert_eq!(p["proxy"]["seen"], true);

    let b = w.send(get("/admin/support-bundle").token(&root)).await;
    assert_eq!(b.status, StatusCode::OK);
    let text = b.json().to_string();
    assert!(text.contains("swiftly-engine") && !text.to_lowercase().contains("password"));
    // OPS-1: version, health and the log lines are in the bundle (the server adds `config`).
    let j = b.json();
    assert!(j["version"].is_string() && j["status"].is_string() && j["log"].is_array());
    assert!(j["log"].as_array().unwrap().len() <= 500);

    // Per-person library access: restrict bob to nothing, then lift it.
    let u = w.send(get("/admin/users").token(&root)).await.json();
    let bob = u["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "bob")
        .unwrap()
        .clone();
    assert_eq!(bob["libraries"].as_array().unwrap().len(), 1);
    let id = bob["id"].as_str().unwrap();
    let r = w
        .send(
            get(&format!("/admin/users/{id}"))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"libraries": []})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let u = w.send(get("/admin/users").token(&root)).await.json();
    let bob = u["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "bob")
        .unwrap();
    assert_eq!(bob["libraries"], json!([]));
    let r = w
        .send(
            get(&format!("/admin/users/{id}"))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"allLibraries": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let u = w.send(get("/admin/users").token(&root)).await.json();
    let bob = u["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "bob")
        .unwrap();
    assert!(bob["libraries"].is_null());
}

/// SEC-3: the admin user API reads and sets "block unrated items" and the remote bitrate limit.
#[tokio::test]
async fn admin_sets_block_unrated_and_the_remote_bitrate_limit() {
    let w = world();
    let root = w.login("root").await;
    let find = |v: &serde_json::Value| {
        v["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "bob")
            .unwrap()
            .clone()
    };
    let list = w.send(get("/admin/users").token(&root)).await.json();
    let b = find(&list);
    assert_eq!(b["blockUnratedItems"], json!([]));
    assert_eq!(b["remoteBitrateLimit"], 0);
    let id = b["id"].as_str().unwrap().to_owned();
    let patch = |body: serde_json::Value| {
        let w = &w;
        let root = &root;
        let id = &id;
        async move {
            w.send(
                get(&format!("/admin/users/{id}"))
                    .method(Method::PATCH)
                    .token(root)
                    .json(body),
            )
            .await
        }
    };
    let r =
        patch(json!({"blockUnratedItems": ["Movie", "Series"], "remoteBitrateLimit": 4_000_000}))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let b = find(&w.send(get("/admin/users").token(&root)).await.json());
    assert_eq!(b["blockUnratedItems"], json!(["Movie", "Series"]));
    assert_eq!(b["remoteBitrateLimit"], 4_000_000);
    // an unknown group is refused and changes nothing
    let bad = patch(json!({"blockUnratedItems": ["Cartoons"]})).await;
    assert!(bad.status.is_client_error(), "{}", bad.status);
    let b = find(&w.send(get("/admin/users").token(&root)).await.json());
    assert_eq!(b["blockUnratedItems"], json!(["Movie", "Series"]));
    // other patches leave both alone; an empty list and 0 turn them off
    patch(json!({"enableTranscoding": true})).await;
    let b = find(&w.send(get("/admin/users").token(&root)).await.json());
    assert_eq!(b["remoteBitrateLimit"], 4_000_000);
    patch(json!({"blockUnratedItems": [], "remoteBitrateLimit": 0})).await;
    let b = find(&w.send(get("/admin/users").token(&root)).await.json());
    assert_eq!(b["blockUnratedItems"], json!([]));
    assert_eq!(b["remoteBitrateLimit"], 0);
}

#[tokio::test]
async fn the_series_total_of_the_overview_is_the_one_of_the_board() {
    let w = world();
    let root = w.login("root").await;
    // One show that sits in two libraries counts once, in the overview as on the board.
    let dup = |lib: Id, key: &str| {
        let mut up = common::item(lib, ItemKind::Series, "Twice", key, None, None, vec![]);
        up.provider_ids = vec![(Provider::Tmdb, "4242".into())];
        up
    };
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            dup(w.lib_shows, "series:twice:a"),
            dup(w.lib_movies, "series:twice:b"),
        ],
    )
    .unwrap();
    let o = w.send(get("/admin/overview").token(&root)).await.json();
    let board = w
        .send(get("/items?kind=series&recursive=true&limit=1").token(&root))
        .await
        .json();
    assert_eq!(o["counts"]["series"], board["total"]);
    assert_eq!(o["counts"]["series"].as_u64().unwrap(), 2, "Show and Twice");
}

#[tokio::test]
async fn lockout_unlock_route_is_administrator_only_and_the_list_shows_the_lock() {
    let w = world();
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let alice = w.alice;
    let url = format!("/admin/users/{alice}/unlock");
    let r = w
        .send(get(&url).method(Method::POST).token(&bob).json(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&url).method(Method::POST).token(&root).json(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["unlocked"], true);
    let r = w
        .send(
            get(&format!("/admin/users/{}/unlock", Id::from_bytes([5; 16])))
                .method(Method::POST)
                .token(&root)
                .json(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let u = w.send(get("/admin/users").token(&root)).await.json();
    assert!(
        u["users"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["lockedUntil"].is_null())
    );
}

/// A first age limit hides unrated titles and the answer says so; an admin can open them again.
#[tokio::test]
async fn a_new_age_limit_hides_unrated_until_the_admin_opens_them() {
    let w = world();
    let root = w.login("root").await;
    let bob = || async {
        let list = w.send(get("/admin/users").token(&root)).await.json();
        let users = list["users"].as_array().unwrap().clone();
        users.into_iter().find(|x| x["name"] == "bob").unwrap()
    };
    let id = bob().await["id"].as_str().unwrap().to_owned();
    let patch = |body: serde_json::Value| {
        w.send(
            get(&format!("/admin/users/{id}"))
                .method(Method::PATCH)
                .token(&root)
                .json(body),
        )
    };
    assert_eq!(
        patch(json!({"parentalRating": "6"})).await.status,
        StatusCode::OK
    );
    let groups = bob().await["blockUnratedItems"].as_array().unwrap().len();
    assert_eq!(groups, engine_domain::UnratedItem::ALL.len());
    let r = patch(json!({"blockUnratedItems": []})).await;
    assert_eq!(r.status, StatusCode::OK);
    let b = bob().await;
    assert_eq!(b["blockUnratedItems"], json!([]));
    assert_eq!(b["parentalRating"], "6");
}

/// The phone gets the address the administrator's browser used, not the server's own guess
/// (in a container that is an address nobody else can reach).
#[tokio::test]
async fn the_home_address_is_the_one_the_browser_used() {
    let w = world();
    let root = w.login("root").await;
    let lan = async |host: &str, more: &[(&'static str, &str)]| {
        let mut r = get("/admin/server").token(&root).header("host", host);
        for (k, v) in more {
            r = r.header(k, v);
        }
        w.send(r).await.json()["lanUrl"].clone()
    };
    assert_eq!(
        lan("192.168.1.30:18096", &[]).await,
        "http://192.168.1.30:18096"
    );
    assert_eq!(lan("nas.local:8096", &[]).await, "http://nas.local:8096");
    // Through a proxy the Host is the proxy's business; a made-up one is never repeated.
    for (host, more) in [
        ("192.168.7.7:18096", &[("x-forwarded-for", "10.0.0.2")][..]),
        ("192.168.7.7:18096", &[("referer", "https://tv.home/web/")]),
        ("tv.example.org", &[]),
        ("localhost:18096", &[]),
        ("192.168.7.7:18096/<b>", &[]),
    ] {
        let got = lan(host, more).await;
        let text = got.as_str().unwrap_or_default();
        assert!(
            !text.contains("192.168.7.7")
                && !text.contains("example")
                && !text.contains("localhost"),
            "{host}: {got}"
        );
    }
}

#[tokio::test]
async fn an_administrator_renames_the_server_everywhere_at_once() {
    let w = world();
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let rename = async |t: &str, name: &str| {
        w.send(
            get("/admin/server")
                .method(Method::PATCH)
                .token(t)
                .json(json!({ "name": name })),
        )
        .await
    };
    let shown = async || w.send(get("/system")).await.json()["name"].clone();
    let before = shown().await;
    assert_eq!(rename(&bob, "Mine").await.status, StatusCode::FORBIDDEN);
    for bad in ["", "   ", "two\nlines", &"x".repeat(65)] {
        let r = rename(&root, bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(shown().await, before);
    let r = rename(&root, "  Wohnzimmer  ").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["name"], "Wohnzimmer");
    assert_eq!(shown().await, "Wohnzimmer");
    let v = w.send(get("/admin/server").token(&root)).await.json();
    assert_eq!(v["name"], "Wohnzimmer");
}

/// `playDecisions`: how each film was decided and why, also the ones that stay original.
#[tokio::test]
async fn the_transcoding_page_lists_how_films_were_decided() {
    let w = world_converting();
    let root = w.login("root").await;
    let token = w.login("alice").await;
    let plan = async |kbps: Option<u32>| {
        let mut body = json!({"itemId": w.movie.to_string(), "capabilities": {
            "containers": ["mkv"], "videoCodecs": ["h264"], "audioCodecs": ["eac3"],
            "subtitles": [], "hdr": false, "dv": false}});
        if let Some(k) = kbps {
            body["maxBitrateKbps"] = json!(k);
        }
        let r = w
            .send(
                get("/playback/plan")
                    .method(Method::POST)
                    .token(&token)
                    .json(body),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        r.json()
    };
    plan(None).await;
    plan(Some(20_000)).await;
    let heavy = plan(Some(4_000)).await;
    assert_eq!(heavy["method"], "transcode");
    // Switched off: the film plays as it is, and both the player and the admin hear why.
    engine_domain::SettingRepo::set(&w.repos, "transcoding.enabled", json!(false), 1).unwrap();
    let off = plan(Some(4_000)).await;
    assert_eq!(off["method"], "direct_play");
    assert_eq!(
        off["reasons"],
        json!(["bitrate_too_high", "transcoding_off"])
    );

    let v = w.send(get("/admin/transcoding").token(&root)).await.json();
    let all = v["playDecisions"].as_array().unwrap();
    let seen: Vec<Value> = all
        .iter()
        .map(|d| json!([d["method"], d["limit"], d["reasons"]]))
        .collect();
    assert_eq!(
        json!(seen),
        json!([
            [
                "original",
                4_000_000,
                ["bitrate_too_high", "transcoding_off"]
            ],
            ["picture_converted", 4_000_000, ["bitrate_too_high"]],
            ["original", 20_000_000, ["fits_limit"]],
            ["original", null, ["no_limit"]],
        ])
    );
    let d = &all[0];
    assert_eq!(
        (&d["user"], &d["api"]),
        (&json!("alice"), &json!("swiftly"))
    );
    assert_eq!(d["bitrate"], 8_000_000);
    assert_eq!(d["bitrateSource"], "known");
    assert_eq!(
        (&d["conversionOn"], &d["mayConvert"]),
        (&json!(false), &json!(true))
    );
    assert!(d["title"].is_string() && d["at"].is_number());
    // No token, no address, no path.
    let text = all.iter().map(Value::to_string).collect::<String>();
    assert!(!text.contains("sig") && !text.contains(&token) && !text.contains(".mkv"));
}
