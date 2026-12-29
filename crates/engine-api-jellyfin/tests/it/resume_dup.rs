//! One title in two libraries (same content key, so the same user data) is listed once in
//! Continue Watching, Next Up, the legacy list and the `IsResumable` filter. The copy is
//! chosen by rule, and a user who may not see a library never gets its copy.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::Method;
use common::*;
use engine_auth::hash_password;
use engine_domain::*;
use serde_json::{Value, json};

fn lib(w: &World, name: &str, kind: LibraryKind) -> Library {
    LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: name.into(),
            kind,
            roots: vec![w.root.join(name)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn up(
    l: &Library,
    kind: ItemKind,
    title: &str,
    ck: &str,
    parent: Option<ParentRef>,
    numbers: Option<Numbers>,
    size: u64,
) -> ItemUpsert {
    let files = (kind == ItemKind::Episode || kind == ItemKind::Movie)
        .then(|| FileUpsert {
            dir: DirRef {
                library: l.id,
                abs_path: l.roots[0].join("d"),
            },
            name: format!("{ck}.mkv").replace(':', "_"),
            size,
            mtime_ns: 5,
            created_ms: Some(1),
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 0,
            media: None,
            existing_file: None,
        })
        .into_iter()
        .collect();
    ItemUpsert {
        library: l.id,
        kind,
        parent,
        existing: None,
        logical_key: format!("{}:{ck}", l.name),
        content_key: ck.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2025),
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files,
    }
}

/// "Adults" with episodes 1..=3 in `l`; every copy shares the content keys.
fn adults(w: &World, l: &Library, size: u64) -> Vec<Id> {
    let n = |e| {
        Some(Numbers {
            season: Some(2),
            episode: e,
            ..Numbers::default()
        })
    };
    let mut b = vec![
        up(
            l,
            ItemKind::Series,
            "Adults",
            "name:series:adults:2025",
            None,
            None,
            0,
        ),
        up(
            l,
            ItemKind::Season,
            "Season 2",
            "name:series:adults:2025:S2",
            Some(ParentRef::InBatch(0)),
            n(None),
            0,
        ),
    ];
    for e in 1..=3 {
        b.push(up(
            l,
            ItemKind::Episode,
            &format!("Ep {e}"),
            &format!("name:series:adults:2025:S2E{e}"),
            Some(ParentRef::InBatch(1)),
            n(Some(e)),
            size,
        ));
    }
    ItemRepo::upsert_batch(&w.repos, b).unwrap()
}

fn user(w: &World, name: &str, folders: Option<Vec<Id>>) -> Id {
    let policy = match folders {
        Some(f) => Policy {
            enable_all_folders: false,
            enabled_folders: f,
            ..Policy::default()
        },
        None => Policy::default(),
    };
    UserRepo::create(
        &w.repos,
        NewUser {
            name: name.into(),
            password_hash: Some(hash_password("secret-pass").unwrap()),
            policy,
            now: 1,
        },
    )
    .unwrap()
    .id
}

async fn json_of(w: &World, t: &str, path: &str) -> Vec<Value> {
    let v = w.send(get(path).token(t)).await.json();
    v["Items"].as_array().or(v.as_array()).unwrap().clone()
}

struct Setup {
    w: World,
    tv: Library,
    test: Library,
    ids: [Id; 2],
    tv_eps: Vec<Id>,
    test_eps: Vec<Id>,
}

/// Library "Test" (mixed) is created first and its copy is older, so only the rule can pick TV.
fn setup() -> Setup {
    let w = world();
    let test = lib(&w, "Test", LibraryKind::Mixed);
    let tv = lib(&w, "TV", LibraryKind::Shows);
    let test_eps = adults(&w, &test, 500);
    let tv_eps = adults(&w, &tv, 100);
    let ids = [
        user(&w, "tvonly", Some(vec![tv.id])),
        user(&w, "testonly", Some(vec![test.id])),
    ];
    Setup {
        w,
        tv,
        test,
        ids,
        tv_eps,
        test_eps,
    }
}

async fn progress(w: &World, t: &str, item: Id, pos: i64) {
    let r = w
        .send(
            get("/Sessions/Playing/Progress")
                .method(Method::POST)
                .token(t)
                .json(
                    json!({"ItemId": item.to_string(), "PositionTicks": pos, "IsPaused": false,
                    "PlayMethod": "DirectPlay", "CanSeek": true}),
                ),
        )
        .await;
    assert_eq!(r.status.as_u16(), 204);
}

async fn played(w: &World, t: &str, uid: Id, item: Id) {
    let r = w
        .send(
            get(&format!("/Users/{uid}/PlayedItems/{item}"))
                .method(Method::POST)
                .token(t),
        )
        .await;
    assert!(r.status.is_success());
}

#[tokio::test]
async fn resume_lists_a_title_in_two_libraries_once() {
    let s = setup();
    let t = s.w.login("alice").await;
    // both copies carry the position (same content key)
    progress(&s.w, &t, s.test_eps[3], 600_000_000).await;
    let uid = s.w.alice;
    let items = json_of(&s.w, &t, &format!("/UserItems/Resume?userId={uid}")).await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0]["Id"],
        s.tv_eps[3].to_string(),
        "shows library wins over mixed"
    );
    let legacy = json_of(&s.w, &t, &format!("/Users/{uid}/Items/Resume")).await;
    assert_eq!(legacy.len(), 1);
    let filt = json_of(
        &s.w,
        &t,
        &format!("/Items?userId={uid}&Recursive=true&Filters=IsResumable&IncludeItemTypes=Episode"),
    )
    .await;
    assert_eq!(filt.len(), 1, "{filt:?}");
}

#[tokio::test]
async fn limited_user_gets_the_copy_of_their_library() {
    let s = setup();
    for (name, want) in [("tvonly", s.tv_eps[3]), ("testonly", s.test_eps[3])] {
        let t = s.w.login(name).await;
        progress(&s.w, &t, want, 600_000_000).await;
        let items = json_of(&s.w, &t, "/UserItems/Resume").await;
        assert_eq!(items.len(), 1, "{name}: {items:?}");
        assert_eq!(items[0]["Id"], want.to_string(), "{name}");
    }
    let _ = (&s.tv, &s.test);
}

#[tokio::test]
async fn next_up_lists_a_series_in_two_libraries_once() {
    let s = setup();
    let t = s.w.login("alice").await;
    played(&s.w, &t, s.w.alice, s.tv_eps[2]).await;
    let uid = s.w.alice;
    let items = json_of(&s.w, &t, &format!("/Shows/NextUp?userId={uid}")).await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["Id"], s.tv_eps[3].to_string());
    for (k, name) in ["tvonly", "testonly"].into_iter().enumerate() {
        let t = s.w.login(name).await;
        let ep = if k == 0 { s.tv_eps[2] } else { s.test_eps[2] };
        played(&s.w, &t, s.ids[k], ep).await;
        let items = json_of(&s.w, &t, "/Shows/NextUp").await;
        assert_eq!(items.len(), 1, "{name}: {items:?}");
        let want = if name == "tvonly" {
            s.tv_eps[3]
        } else {
            s.test_eps[3]
        };
        assert_eq!(items[0]["Id"], want.to_string(), "{name}");
    }
}
