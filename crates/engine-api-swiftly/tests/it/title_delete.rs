//! Deleting a title over the HTTP routes: who may, the lock, the names under `features`, and the shape of the answers. What is
//! deleted is covered in engine-requests (`arr_flow::title_delete`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_core::advanced::Feature;
use engine_db::Store;
use engine_domain::Id;
use engine_requests::{RELEASED, Released};
use serde_json::{Value, json};

use crate::common::{World, get};
use crate::request_cleanup::{OPEN, call, rig_with};

const SHUT: Released = Released {
    after_watching: true,
    with_files: true,
    delete_title: false,
};

/// A film of the library without a file, and the paths of its two routes.
fn film(store: &Store) -> (Id, [String; 2]) {
    let id = Id::from_bytes([77; 16]);
    store
        .db()
        .write_blocking(move |tx| {
            let c = tx.conn();
            c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies','[]',0,'idle')", rusqlite::params![vec![9u8; 16]]).unwrap();
            c.execute("INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,year,confidence,added_at,modified_at) VALUES (?1,?2,'movie','k','k','Sintel','sintel',2010,'high',0,0)", rusqlite::params![id.as_bytes().to_vec(), vec![9u8; 16]]).unwrap();
            Ok(())
        })
        .unwrap();
    (
        id,
        ["delete-preview", "delete"].map(|p| format!("/items/{id}/{p}")),
    )
}

async fn both(w: &World, [preview, delete]: &[String; 2], token: &str) -> [(StatusCode, Value); 2] {
    let body = json!({"fingerprint": "x", "parts": ["y"], "files": []});
    let a = w.send(call(Method::GET, preview, token, None)).await;
    let b = w.send(call(Method::POST, delete, token, Some(body))).await;
    [(a.status, a.json()), (b.status, b.json())]
}

#[tokio::test]
async fn deleting_a_title_is_for_administrators_only_released_or_not() {
    for released in [OPEN, SHUT] {
        let (w, store) = rig_with(released);
        let (_, urls) = film(&store);
        for who in ["alice", "bob"] {
            let t = w.login(who).await;
            for (status, body) in both(&w, &urls, &t).await {
                assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {body}");
                assert_eq!(body["code"], "forbidden");
            }
            // Not even whether a body or a title is any good is told.
            let odd = w
                .send(call(Method::POST, &urls[1], &t, Some(json!({"x": 1}))))
                .await;
            assert_eq!(odd.status, StatusCode::FORBIDDEN);
        }
        for (m, u) in [(Method::GET, &urls[0]), (Method::POST, &urls[1])] {
            let r = w.send(get(u).method(m)).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        }
    }
}

#[tokio::test]
async fn while_deleting_is_locked_an_administrator_reads_that() {
    let (w, store) = rig_with(SHUT);
    let (_, urls) = film(&store);
    let root = w.login("root").await;
    for (status, body) in both(&w, &urls, &root).await {
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            (&body["code"], &body["values"]),
            (&json!("delete_locked"), &Value::Null)
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .ends_with("Es wurde nichts gelöscht."),
            "{body}"
        );
        assert!(body["requestId"].is_string(), "{body}");
    }
}

#[tokio::test]
async fn the_answers_have_the_shape_of_the_contract() {
    let (w, store) = rig_with(OPEN);
    let (id, urls) = film(&store);
    let root = w.login("root").await;
    let [(status, v), (post, no)] = both(&w, &urls, &root).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let print = v["fingerprint"].as_str().unwrap();
    assert!(!print.is_empty());
    assert_eq!(
        v,
        json!({
            "fingerprint": print,
            "item": {"id": id.to_string(), "kind": "movie", "title": "Sintel", "year": 2010},
            "running": false, "possible": false,
            "why": "Von diesem Titel ist nichts mehr da.", "code": "title_empty", "values": null,
            "parts": []
        })
    );
    assert_eq!(
        (post, &no["code"]),
        (StatusCode::CONFLICT, &json!("delete_changed")),
        "{no}"
    );
    let body = json!({"fingerprint": print, "parts": ["y"], "files": []});
    let r = w
        .send(call(Method::POST, &urls[1], &root, Some(body)))
        .await;
    assert_eq!(
        (r.status, &r.json()["code"]),
        (StatusCode::BAD_REQUEST, &json!("part_unknown"))
    );
    for odd in [
        json!({"fingerprint": print, "parts": [], "files": []}),
        json!({"fingerprint": print, "files": []}),
        json!({"fingerprint": print, "parts": ["y"], "files": [], "episodes": [1]}),
    ] {
        let r = w.send(call(Method::POST, &urls[1], &root, Some(odd))).await;
        assert_eq!(
            (r.status, &r.json()["code"]),
            (StatusCode::BAD_REQUEST, &json!("invalid_request"))
        );
    }
    for unknown in [Id::from_bytes([1; 16]).to_string(), "nope".into()] {
        let urls = ["delete-preview", "delete"].map(|p| format!("/items/{unknown}/{p}"));
        for (status, _) in both(&w, &urls, &root).await {
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }
}

/// Whether a page shows "Löschen": the same people, the same lock, and one word.
#[tokio::test]
async fn whether_deleting_is_offered_is_one_word_for_administrators() {
    for released in [OPEN, SHUT] {
        let (w, store) = rig_with(released);
        let (id, _) = film(&store);
        let url = format!("/items/{id}/delete-offer");
        assert_eq!(w.send(get(&url)).await.status, StatusCode::UNAUTHORIZED);
        let bob = w.login("bob").await;
        let r = w.send(call(Method::GET, &url, &bob, None)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        let root = w.login("root").await;
        let r = w.send(call(Method::GET, &url, &root, None)).await;
        if released.delete_title {
            // Nobody is connected.
            assert_eq!(
                (r.status, r.json()),
                (StatusCode::OK, json!({"offered": false}))
            );
        } else {
            assert_eq!(r.json()["code"], "delete_locked");
        }
        let url = format!("/items/{}/delete-offer", Id::from_bytes([1; 16]));
        let r = w.send(call(Method::GET, &url, &root, None)).await;
        assert_eq!(r.status == StatusCode::NOT_FOUND, released.delete_title);
    }
}

/// A title no service knows: the administrator is offered it all the same, nobody else is.
#[tokio::test]
async fn a_title_no_service_knows_is_offered_to_administrators_only() {
    let (w, store) = crate::request_cleanup::rig_own(OPEN);
    let (id, _) = film(&store);
    let system = w.send(get("/system")).await.json();
    let names = system["features"].as_array().unwrap();
    assert!(names.iter().any(|f| f == "delete-title"), "{system}");
    let url = format!("/items/{id}/delete-offer");
    let root = w.login("root").await;
    let r = w.send(call(Method::GET, &url, &root, None)).await;
    assert_eq!(
        (r.status, r.json()),
        (StatusCode::OK, json!({"offered": true}))
    );
    let bob = w.login("bob").await;
    let r = w.send(call(Method::GET, &url, &bob, None)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

/// An administrator who signed in with a PIN is refused, so nothing is shown to them that would only fail.
#[tokio::test]
async fn an_administrator_with_a_pin_is_told_no() {
    let (w, store) = rig_with(OPEN);
    let (id, urls) = film(&store);
    let owner = w.session(&w.login("root").await);
    w.core
        .set_pin(&owner, w.root_user, Some("1234"), Some("secret-pass"))
        .unwrap();
    let pin = w
        .core
        .login(engine_core::LoginRequest {
            username: "root".into(),
            password: Some("1234".to_owned().into()),
            client: engine_auth::ClientAuth {
                client: "Swiftly".into(),
                device: "Phone".into(),
                device_id: "pin-dev".into(),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap();
    assert!(pin.device.pin_login);
    let t = pin.token.expose();
    let url = format!("/items/{id}/delete-offer");
    let r = w.send(call(Method::GET, &url, t, None)).await;
    assert_eq!(
        (r.status, &r.json()["code"]),
        (StatusCode::FORBIDDEN, &json!("forbidden"))
    );
    for (status, body) in both(&w, &urls, t).await {
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
}

/// While a Seerr holds the requests nothing is deleted here, and the name is not there either.
#[tokio::test]
async fn with_a_seerr_deleting_is_not_named() {
    let (mut w, store) = rig_with(OPEN);
    crate::request_cleanup::connect(&store);
    let named = async |w: &World| {
        let system = w.send(get("/system")).await.json();
        let names = system["features"].as_array().unwrap();
        names.iter().any(|f| f == "delete-title")
    };
    assert!(named(&w).await);
    w.app = w
        .app
        .clone()
        .layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    assert!(!named(&w).await);
}

/// An administrator can have limits, too. What they do not let them see is not there: neither what it is called nor that it can go.
#[tokio::test]
async fn a_title_an_administrator_may_not_see_is_not_found() {
    let (w, store) = rig_with(OPEN);
    let id = w.secret_movie;
    store
        .db()
        .write_blocking(move |tx| {
            let c = tx.conn();
            c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'P','movies','[]',0,'idle')", rusqlite::params![vec![9u8; 16]]).unwrap();
            c.execute("INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,year,confidence,added_at,modified_at) VALUES (?1,?2,'movie','k','k','Secret','secret',2021,'high',0,0)", rusqlite::params![id.as_bytes().to_vec(), vec![9u8; 16]]).unwrap();
            Ok(())
        })
        .unwrap();
    let urls = ["delete-preview", "delete"].map(|p| format!("/items/{id}/{p}"));
    let root = w.login("root").await;
    let [(open, _), _] = both(&w, &urls, &root).await;
    assert_eq!(open, StatusCode::OK, "without limits it is there");
    let mut policy = w.session(&root).user.policy.clone();
    policy.enable_all_folders = false;
    policy.enabled_folders.clear();
    engine_domain::UserRepo::set_policy(&w.repos, w.root_user, policy).unwrap();
    for (status, body) in both(&w, &urls, &root).await {
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(!body.to_string().contains("Secret"), "{body}");
    }
}

/// Swiftly Player 1.2.0 shows its entry to people who are no administrators as soon as it reads the old name.
#[tokio::test]
async fn the_old_name_is_never_sent_whatever_is_switched_on() {
    let all = engine_api_swiftly::features(engine_api_swiftly::FeatureSwitches {
        quick_connect: true,
        requests: true,
        music_requests: true,
        music_fetch: true,
        delete_title: true,
        delete_requests: true,
        hidden: Feature::ALL.to_vec(),
    });
    assert!(all.iter().any(|f| f == "delete-title"), "{all:?}");
    assert!(!all.iter().any(|f| f == "wish-delete-files"), "{all:?}");
    // And nobody writes it anywhere else in the crate that answers.
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    for f in std::fs::read_dir(src).unwrap() {
        let f = f.unwrap().path();
        if f.extension().is_some_and(|e| e == "rs") {
            files += 1;
            let text = std::fs::read_to_string(&f).unwrap();
            let mut code = text.lines().filter(|l| !l.trim_start().starts_with("//"));
            assert!(
                !code.any(|l| l.contains("wish-delete-files")),
                "{}",
                f.display()
            );
        }
    }
    assert!(files > 20);
}

/// What this very version lets go, with its own switches and nothing opened by the test: a title, by an administrator, who confirmed
/// what goes, while a Radarr or Sonarr is connected. The older way of deleting files is never named.
#[tokio::test]
async fn as_released_only_an_administrator_deletes_with_a_confirmed_list_and_a_service() {
    let (w, store) = rig_with(RELEASED);
    let (id, urls) = film(&store);
    let offer = format!("/items/{id}/delete-offer");
    let named = async || {
        let system = w.send(get("/system")).await.json();
        let names = system["features"].as_array().unwrap().clone();
        assert!(!names.iter().any(|f| f == "wish-delete-files"), "{system}");
        names.iter().any(|f| f == "delete-title")
    };
    let root = w.login("root").await;
    // No service: not named, not offered.
    assert!(!named().await);
    let r = w.send(call(Method::GET, &offer, &root, None)).await;
    assert_eq!(
        (r.status, r.json()),
        (StatusCode::OK, json!({"offered": false}))
    );
    crate::request_cleanup::connect(&store);
    assert!(named().await);
    // Nobody but an administrator, not even with everything confirmed.
    for who in ["alice", "bob"] {
        let t = w.login(who).await;
        for (status, body) in both(&w, &urls, &t).await {
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {body}");
        }
        let r = w.send(call(Method::GET, &offer, &t, None)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{who}");
    }
    // An administrator who did not confirm a list deletes nothing.
    let bare = json!({"fingerprint": "x", "parts": ["y"]});
    let r = w
        .send(call(Method::POST, &urls[1], &root, Some(bare)))
        .await;
    assert_eq!(
        (r.status, &r.json()["code"]),
        (StatusCode::BAD_REQUEST, &json!("list_missing"))
    );
}

/// Asking for it has a name of its own: only with requests of our own that are on, and only where titles can be deleted at all.
#[tokio::test]
async fn asking_for_it_is_named_while_our_own_requests_are_on() {
    use engine_domain::requests::{ArrKind, ArrRepo, ArrService};
    let named = async |w: &World| {
        let bob = w.login("bob").await;
        let r = w.send(call(Method::GET, "/system", &bob, None)).await;
        let l = r.json()["features"].as_array().unwrap().clone();
        l.iter().any(|f| f == "delete-requests")
    };
    for (released, want) in [(OPEN, true), (SHUT, false)] {
        let (w, store) = rig_with(released);
        assert!(!named(&w).await, "requests are not set up");
        let radarr = ArrService {
            id: Id::from_bytes([1; 16]),
            kind: ArrKind::Radarr,
            name: "r".into(),
            url: "http://127.0.0.1:9".into(),
            api_key_enc: None,
            profile_id: None,
            root_folder: None,
            is_4k: false,
            is_default: true,
            tags: vec![],
            series_type: None,
            minimum_availability: None,
            extras: Default::default(),
        };
        ArrRepo::insert(&store, &radarr).unwrap();
        assert_eq!(named(&w).await, want);
    }
}
