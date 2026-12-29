//! SEC-ADMIN: every administrator-only route of the Jellyfin-compatible API refuses a person without
//! administrator rights, method by method. The list of routes comes from the router itself
//! (`route_table`); `route_classes/jellyfin_admin.txt` states what each method needs, compared with
//! Jellyfin 10.11's `RequiresElevation` policy, and the tests fail when
//!
//! - a method of an ADMIN route in `jellyfin_routes.txt` has no decision in the file (a new admin
//!   route cannot slip past),
//! - the file names a method that is not registered,
//! - a plain person ("bob") gets anything but 403 from an ELEVATED or RIGHT method, with valid
//!   parameters and a real item, user and library so that a missing gate cannot hide behind a 404
//!   or 400 (bob's own id is tried too: a person must not change their own rights or delete themselves),
//! - an administrator is refused an ELEVATED method (the gate must not be a blanket refusal),
//! - an administrator-only Jellyfin route that this engine does not offer answers bob with a success.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use crate::common::{World, get, world};
use axum::http::Method;
use serde_json::json;

const TABLE: &str = include_str!("route_classes/jellyfin_admin.txt");
const ROUTES: &str = include_str!("route_classes/jellyfin_routes.txt");

/// `(method, path) -> class` of `jellyfin_admin.txt`.
fn decisions() -> BTreeMap<(String, String), &'static str> {
    let mut m = BTreeMap::new();
    for l in TABLE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let mut p = l.split_whitespace();
        let (c, method, path) = (p.next().unwrap(), p.next().unwrap(), p.next().unwrap());
        assert!(
            ["ELEVATED", "RIGHT", "STATE"].contains(&c),
            "unknown class in {l}"
        );
        assert!(
            m.insert((method.to_owned(), path.to_owned()), c).is_none(),
            "listed twice: {l}"
        );
    }
    m
}

fn admin_class_paths() -> Vec<&'static str> {
    ROUTES
        .lines()
        .filter_map(|l| l.strip_prefix("ADMIN "))
        .collect()
}

#[test]
fn every_method_of_an_admin_route_has_a_decision_and_every_decision_names_a_real_method() {
    let d = decisions();
    let table = engine_api_jellyfin::route_table();
    let mut problems = Vec::new();
    for p in admin_class_paths() {
        let Some((_, methods)) = table.iter().find(|(t, _)| *t == p) else {
            continue; // `jellyfin_routes.txt` is checked against the router by route_classes.rs
        };
        for m in *methods {
            if !d.contains_key(&(m.to_string(), p.to_owned())) {
                problems.push(format!(
                    "{m} {p}: ADMIN route without a line in jellyfin_admin.txt"
                ));
            }
        }
    }
    for (m, p) in d.keys() {
        let ok = table
            .iter()
            .any(|(t, ms)| t == p && ms.contains(&m.as_str()));
        if !ok {
            problems.push(format!(
                "{m} {p}: listed in jellyfin_admin.txt but not registered"
            ));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// A request that gets past parameter checks: a real item, user, library and the common queries.
struct Probe {
    uri: String,
    body: serde_json::Value,
}

fn probe(w: &World, path: &str, user: engine_domain::Id) -> Probe {
    let item = w.movie.to_string();
    let uri = path
        .replace("{id}", &item)
        .replace("{key}", "abc123")
        .replace("{name}", "abc");
    let uri = if path.starts_with("/users/{id}") {
        path.replace("{id}", &user.to_string())
    } else {
        uri
    };
    let q = [
        uri.as_str(),
        "?id=device-x&type=Primary&imageUrl=https%3A%2F%2Fexample.invalid%2Fa.jpg&name=probe",
        "&playSessionId=abc123&app=probe&Name=probe&userId=",
        &user.to_string(),
        "&Ids=",
        &item,
    ]
    .concat();
    Probe {
        uri: q,
        body: json!({
            "Id": w.lib_movies.to_string(), "Name": "probe", "Ids": [item],
            "LibraryOptions": {}, "Policy": {"IsAdministrator": true},
            "Url": "https://example.invalid/", "Type": "m3u", "App": "probe",
            "Title": "probe", "Description": "probe",
        }),
    }
}

async fn call(w: &World, m: &str, p: &Probe, token: &str) -> u16 {
    let r = get(&p.uri)
        .method(m.parse::<Method>().unwrap())
        .json(p.body.clone())
        .token(token);
    w.send(r).await.status.as_u16()
}

#[tokio::test]
async fn a_person_without_admin_rights_gets_403_from_every_elevated_method() {
    let w = world();
    let mut bob = w.login("bob").await;
    let mut problems = Vec::new();
    let mut tried = 0;
    for ((m, path), class) in decisions() {
        if class == "STATE" {
            continue;
        }
        // The person routes are tried on another person and on bob himself.
        let targets = if path.starts_with("/users/{id}") {
            vec![w.alice, w.bob]
        } else {
            vec![w.alice]
        };
        for target in targets {
            let p = probe(&w, &path, target);
            tried += 1;
            let mut s = call(&w, &m, &p, &bob).await;
            if s == 401 {
                // The route ended bob's session: sign in again.
                bob = w.login("bob").await;
                s = call(&w, &m, &p, &bob).await;
            }
            if s != 403 {
                problems.push(format!(
                    "{m} {path} ({class}, target {target}) answered {s}, want 403"
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
    assert!(tried >= 50, "the walk covered only {tried} requests");
}

#[tokio::test]
async fn administrators_pass_the_gate_of_every_elevated_method() {
    // Guards the walk above against a world where everything is refused for a reason that has
    // nothing to do with rights. One fresh world per method: some of them delete or sign out.
    let mut problems = Vec::new();
    for ((m, path), class) in decisions() {
        if class != "ELEVATED" {
            continue;
        }
        let w = world();
        crate::rights::set(&w, w.alice, |p| p.is_administrator = true);
        let t = w.login("alice").await;
        let p = probe(&w, &path, w.bob);
        let s = call(&w, &m, &p, &t).await;
        if s == 401 || s == 403 {
            problems.push(format!("{m} {path} answered {s} to an administrator"));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Administrator-only Jellyfin routes (Jellyfin 10.11 `RequiresElevation`) that this engine does
/// not offer: the answer must never be a success, for a plain person or without a token.
#[tokio::test]
async fn administrator_routes_the_engine_does_not_offer_never_succeed() {
    const NOT_OFFERED: &[(&str, &str)] = &[
        ("POST", "/Startup/Configuration"),
        ("POST", "/Startup/User"),
        ("POST", "/Startup/Complete"),
        ("GET", "/Startup/Configuration"),
        ("GET", "/Startup/FirstUser"),
        ("POST", "/System/Shutdown"),
        ("POST", "/System/Configuration"),
        ("POST", "/System/Configuration/branding"),
        ("GET", "/Environment/DirectoryContents?path=/"),
        ("GET", "/Environment/Drives"),
        ("GET", "/Environment/NetworkShares"),
        ("GET", "/Environment/ParentPath?path=/etc"),
        ("POST", "/Environment/ValidatePath"),
        ("POST", "/Library/VirtualFolders?name=x"),
        ("DELETE", "/Library/VirtualFolders?name=x"),
        ("POST", "/Library/VirtualFolders/Name?name=x&newName=y"),
        ("POST", "/Library/VirtualFolders/Paths?name=x"),
        ("DELETE", "/Library/VirtualFolders/Paths?name=x&path=/"),
        ("POST", "/Library/VirtualFolders/Paths/Update"),
        ("POST", "/ScheduledTasks/abc/Triggers"),
        ("POST", "/Packages/Installed/abc"),
        ("DELETE", "/Packages/Installing/abc"),
        ("POST", "/Repositories"),
        ("DELETE", "/Plugins/abc"),
        ("DELETE", "/Plugins/abc/1.0.0"),
        ("POST", "/Plugins/abc/1.0.0/Enable"),
        ("POST", "/Plugins/abc/1.0.0/Disable"),
        ("POST", "/Plugins/abc/Configuration"),
        ("GET", "/Plugins/abc/Configuration"),
        ("GET", "/Backup"),
        ("POST", "/Backup/Create"),
        ("POST", "/Backup/Restore"),
        ("GET", "/System/Logs/Log?name=x"),
        ("POST", "/LiveTv/ListingProviders"),
        ("DELETE", "/LiveTv/ListingProviders?id=x"),
        ("GET", "/LiveTv/ListingProviders/Default"),
        ("POST", "/LiveTv/Tuners/abc/Reset"),
    ];
    let w = world();
    let bob = w.login("bob").await;
    let table = engine_api_jellyfin::route_table();
    let mut problems = Vec::new();
    for (m, uri) in NOT_OFFERED {
        let path = uri.split('?').next().unwrap().to_ascii_lowercase();
        // A route the engine does offer is judged by the walk above, not here.
        let offered = table.iter().any(|(t, ms)| {
            ms.contains(m)
                && t.split('/').count() == path.split('/').count()
                && t.split('/')
                    .zip(path.split('/'))
                    .all(|(a, b)| a == b || (a.starts_with('{') && a.ends_with('}')))
        });
        if offered {
            continue;
        }
        let meth = m.parse::<Method>().unwrap();
        let anon = w
            .send(get(uri).method(meth.clone()).json(json!({})))
            .await
            .status
            .as_u16();
        let plain = w
            .send(get(uri).method(meth).json(json!({})).token(&bob))
            .await
            .status
            .as_u16();
        for (who, s) in [("without a token", anon), ("bob", plain)] {
            if (200..400).contains(&s) {
                problems.push(format!("{m} {uri} answered {s} to {who}"));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
