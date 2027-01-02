//! "Löschen anfragen" against a real server: rights and closed libraries over HTTP, and who hears of it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::notice::NoticeRepo;
use engine_domain::requests::{RequestPerm, RequestRights};
use engine_domain::{Id, ItemKind, LibraryKind, NotifyEvent, SettingRepo};
use serde_json::{Value, json};

use super::livetv::call;
use super::notice_rights::{Lab, lab};

async fn until(mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..300 {
        if f().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("not in time");
}

const ALL: &str = "/requests/deletions";

async fn send(l: &Lab, m: Method, url: &str, t: &str, body: Option<Value>) -> (StatusCode, Value) {
    call(
        &l.app.router,
        m,
        &format!("/swiftly/v1{url}"),
        Some(t),
        body,
    )
    .await
}

async fn ask(l: &Lab, item: Id) -> (StatusCode, Value) {
    let body = json!({"itemId": item.to_string(), "reason": "seen"});
    send(l, Method::POST, ALL, &l.session, Some(body)).await
}

fn kid_rights(l: &Lab, perm: RequestPerm, ask_delete: bool) {
    let r = RequestRights {
        perm,
        ask_delete: Some(ask_delete),
        ..RequestRights::default()
    };
    let key = format!("requests.rights.{}", l.kid);
    let v = serde_json::to_value(r).unwrap();
    SettingRepo::set(l.app.store().unwrap(), &key, v, 1).unwrap();
}

/// An open film, and one in a library the kid may not open.
fn two(l: &Lab) -> (Id, Id) {
    let films = l.library("Films", LibraryKind::Movies);
    let locked = l.library("Locked", LibraryKind::Movies);
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![films];
    });
    (
        l.title(films, ItemKind::Movie, "Open", None, 5),
        l.title(locked, ItemKind::Movie, "Closed", None, 6),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_asks_the_administrator_says_no_and_both_hear_of_it() {
    let l = lab().await;
    let (film, _) = two(&l);
    let (st, v) = ask(&l, film).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((&v["state"], &v["own"]), (&json!("open"), &json!(true)));
    assert!(v.get("people").is_none(), "only managers read who asked");
    let id = v["id"].as_str().unwrap().to_owned();
    let page = format!("{ALL}/item/{film}");
    let (_, v) = send(&l, Method::GET, &page, &l.session, None).await;
    assert_eq!(
        (&v["allowed"], &v["request"]["id"]),
        (&json!(true), &json!(id))
    );
    let (_, v) = send(
        &l,
        Method::GET,
        &format!("{ALL}?state=open"),
        &l.admin,
        None,
    )
    .await;
    assert_eq!(
        (&v["total"], &v["deletions"][0]["people"][0]["userName"]),
        (&json!(1), &json!("kid"))
    );
    until(async || {
        let (_, v) = send(&l, Method::GET, "/me/notices", &l.admin, None).await;
        let n = &v["notices"][0];
        n["event"] == "delete_request_pending"
            && n["deleteRequestId"] == json!(id)
            && n["requestId"].is_null()
            && n["text"]["sub"] == "kid"
            && n["about"]["itemId"] == film.to_string()
    })
    .await;

    for (what, body) in [
        ("decline", json!({})),
        ("done", json!({})),
        (
            "approve",
            json!({"fingerprint": "x", "parts": ["y"], "files": []}),
        ),
    ] {
        let url = format!("{ALL}/{id}/{what}");
        let (st, _) = send(&l, Method::POST, &url, &l.session, Some(body)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{what}");
    }
    let no = Some(json!({"reason": "mine"}));
    let (st, v) = send(
        &l,
        Method::POST,
        &format!("{ALL}/{id}/decline"),
        &l.admin,
        no,
    )
    .await;
    assert_eq!((st, &v["state"]), (StatusCode::OK, &json!("declined")));
    until(async || {
        let (_, v) = send(&l, Method::GET, "/me/notices", &l.session, None).await;
        let n = &v["notices"][0];
        n["event"] == "delete_request_declined" && n["text"]["sub"] == "mine"
    })
    .await;
    l.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_title_is_not_found_and_no_right_is_refused() {
    let l = lab().await;
    let (film, closed) = two(&l);
    assert_eq!(ask(&l, closed).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        ask(&l, Id::from_bytes([9; 16])).await.0,
        StatusCode::NOT_FOUND
    );
    let page = format!("{ALL}/item/{closed}");
    let (st, _) = send(&l, Method::GET, &page, &l.session, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let all = RequestRights::default().perm;
    for (perm, on) in [(all, false), (RequestPerm::CREATE_ISSUES, true)] {
        kid_rights(&l, perm, on);
        // The same answer for a title that is there and one that is not.
        for item in [film, closed] {
            assert_eq!(ask(&l, item).await.0, StatusCode::FORBIDDEN);
        }
        let (_, v) = send(&l, Method::GET, "/requests/rights", &l.session, None).await;
        assert_eq!(v["askDelete"], false, "{v}");
    }
    // An app from before this right saves the others: it stays off.
    kid_rights(&l, all, false);
    let body = json!({"userId": l.kid.to_string(), "rights": {"perm": all.bits()}});
    let (st, v) = send(
        &l,
        Method::PUT,
        "/admin/request-rights",
        &l.admin,
        Some(body),
    )
    .await;
    assert!(st.is_success(), "{v}");
    assert_eq!(ask(&l, film).await.0, StatusCode::FORBIDDEN);
    l.app.close();
}

/// The library closes after the kid asked, or an age limit comes: nothing about it is left for them, no notice either.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_that_closes_takes_its_entry_and_its_notices_along() {
    let l = lab().await;
    let (film, _) = two(&l);
    let id = ask(&l, film).await.1["id"].as_str().unwrap().to_owned();
    l.meta(film, "FSK 18", None);
    l.policy(|p| p.parental_rating = Some("FSK 6".into()));
    let (_, v) = send(&l, Method::GET, ALL, &l.session, None).await;
    assert_eq!(v, json!({"deletions": [], "total": 0}));
    let back = format!("{ALL}/{id}/withdraw");
    let (st, _) = send(&l, Method::POST, &back, &l.session, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let url = format!("{ALL}/{id}/done");
    let (st, _) = send(&l, Method::POST, &url, &l.admin, None).await;
    assert_eq!(st, StatusCode::OK);
    until(async || {
        let rows = NoticeRepo::list_recent(l.app.store().unwrap(), l.kid, 9).unwrap();
        rows.iter()
            .any(|n| n.event == NotifyEvent::DeleteRequestDone)
    })
    .await;
    assert!(l.bell().await.is_empty());
    l.policy(|p| p.parental_rating = None);
    assert_eq!(l.bell().await.len(), 1);
    l.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn music_can_be_asked_for_too_and_old_apps_do_not_hear_of_it() {
    let l = lab().await;
    let (song, closed) = {
        let open = l.library("Music", LibraryKind::Music);
        let locked = l.library("Locked", LibraryKind::Music);
        l.policy(|p| {
            p.enable_all_folders = false;
            p.enabled_folders = vec![open];
        });
        (l.song(open, "Here"), l.song(locked, "There"))
    };
    let (st, _) = ask(&l, closed).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v) = ask(&l, song).await;
    assert_eq!((st, &v["kind"]), (StatusCode::OK, &json!("track")), "{v}");
    let id = v["id"].as_str().unwrap().to_owned();
    let (_, v) = send(&l, Method::GET, ALL, &l.admin, None).await;
    assert_eq!(v, json!({"deletions": [], "total": 0}));
    let (_, v) = send(
        &l,
        Method::GET,
        &format!("{ALL}?music=true"),
        &l.admin,
        None,
    )
    .await;
    assert_eq!(v["deletions"][0]["id"], json!(id));
    let files = format!("{ALL}/{id}/files");
    let (st, _) = send(&l, Method::GET, &files, &l.session, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = send(&l, Method::GET, &files, &l.admin, None).await;
    assert_eq!(
        (st, &v["files"][0]["why"]),
        (StatusCode::OK, &json!("no_service")),
        "{v}"
    );
    // Without Lidarr nothing is deleted here.
    let yes = Some(json!({"fingerprint": v["fingerprint"]}));
    let url = format!("{ALL}/{id}/approve");
    let (st, _) = send(&l, Method::POST, &url, &l.session, yes.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send(&l, Method::POST, &url, &l.admin, yes).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // And nobody hears that it is gone while it is there.
    let done = format!("{ALL}/{id}/done");
    let (st, _) = send(&l, Method::POST, &done, &l.admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let open = format!("{ALL}?music=true&state=open");
    let (_, v) = send(&l, Method::GET, &open, &l.admin, None).await;
    assert_eq!(v["total"], json!(1));
}
