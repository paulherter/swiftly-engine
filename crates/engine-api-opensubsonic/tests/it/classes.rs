//! A1.2 endpoint classification: `ENDPOINTS` gives every endpoint of the dispatcher an access
//! class. The tests fail when a table name has no `match` arm behind it (answers 70 to a signed-in
//! person), when a name outside the table answers anything but 70, and check what a caller without
//! credentials, with a wrong token or with an app password / API key may reach on each class.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_api_opensubsonic::{Access, ENDPOINTS, token_for};

use crate::common::*;

fn status_code(v: &serde_json::Value) -> (String, i64) {
    (
        v["status"].as_str().unwrap_or("").to_owned(),
        v["error"]["code"].as_i64().unwrap_or(-1),
    )
}

#[test]
fn the_table_has_unique_lower_case_names_and_all_three_classes() {
    let mut seen = std::collections::BTreeSet::new();
    for (n, _) in ENDPOINTS {
        assert!(seen.insert(*n), "{n} twice");
        assert_eq!(*n, n.to_ascii_lowercase());
    }
    for a in [Access::Open, Access::Person, Access::Owner] {
        assert!(ENDPOINTS.iter().any(|(_, x)| *x == a), "{a:?}");
    }
    for (n, a) in ENDPOINTS {
        assert_eq!(*a == Access::Owner, n.starts_with("swiftly"), "{n}");
    }
}

#[tokio::test]
async fn every_table_name_has_a_handler_and_no_other_name_has() {
    let w = world();
    for (n, _) in ENDPOINTS {
        let r = w.call("alice", n).await;
        let (_, code) = status_code(&r);
        assert_ne!(code, 70, "{n} is in the table but no arm serves it");
    }
    for n in [
        "getfoo",
        "swiftlyfoo",
        "getusers",
        "createuser",
        "deleteuser",
    ] {
        let r = w.call("alice", n).await;
        assert_eq!(status_code(&r), ("failed".into(), 70), "{n}");
    }
}

#[tokio::test]
async fn without_credentials_nothing_but_the_extension_list_answers() {
    let w = world();
    for (n, _) in ENDPOINTS {
        let r = w.get(&format!("/rest/{n}?f=json")).await;
        let (st, code) = status_code(&r.json());
        if *n == "getopensubsonicextensions" {
            assert_eq!(st, "ok");
        } else {
            assert_eq!(
                (st.as_str(), code),
                ("failed", 10),
                "{n} without credentials"
            );
            let r = w.get(&format!("/rest/{n}.view?f=json")).await;
            assert_eq!(status_code(&r.json()).0, "failed", "{n}.view");
        }
    }
}

#[tokio::test]
async fn a_wrong_token_or_an_unknown_key_opens_nothing() {
    let w = world();
    let secret = w.app_password(w.alice);
    let bad = token_for(&secret, "right-salt");
    for (n, _) in ENDPOINTS {
        if *n == "getopensubsonicextensions" {
            continue;
        }
        let r = w
            .get(&format!("/rest/{n}?u=alice&t={bad}&s=other-salt&f=json"))
            .await;
        assert_eq!(
            status_code(&r.json()).0,
            "failed",
            "{n} with a token made for another salt"
        );
        let r = w.get(&format!("/rest/{n}?apiKey=nope&f=json")).await;
        assert_eq!(
            status_code(&r.json()).0,
            "failed",
            "{n} with an unknown API key"
        );
    }
}

#[tokio::test]
async fn an_app_password_or_key_never_manages_app_passwords() {
    let w = world();
    let secret = w.app_password(w.alice);
    for (n, a) in ENDPOINTS {
        if *a != Access::Owner {
            continue;
        }
        for q in [
            format!("u=alice&p={secret}"),
            format!("u=alice&t={}&s=salty", token_for(&secret, "salty")),
            format!("apiKey={secret}"),
        ] {
            let r = w.get(&format!("/rest/{n}?{q}&f=json")).await;
            assert_eq!(status_code(&r.json()).0, "failed", "{n} with {q}");
        }
    }
}
