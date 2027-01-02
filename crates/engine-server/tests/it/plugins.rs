//! Plugins on a real server: who may install one, and what its actions reach.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use axum::http::{Method, StatusCode};
use engine_domain::{
    Confidence, Id, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, MetaRepo, NewLibrary,
    Policy, UserRepo,
};
use engine_server::{App, boot_with_key};
use serde_json::{Value, json};

use super::arr1::no_watch_scanner;
use super::livetv::{call, login};
use super::notice_push::{config, login_as, ok};

#[allow(dead_code)]
#[path = "../../../engine-plugins/tests/it/common.rs"]
mod wasm;

struct Lab {
    app: App,
    admin: String,
    kid: Id,
    kid_token: String,
    film: Id,
    tmp: tempfile::TempDir,
}

async fn lab() -> Lab {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    cfg.plugins_dev_dir = Some(tmp.path().join("work"));
    let app = boot_with_key(&cfg, no_watch_scanner(), None);
    app.store().unwrap().nothing_unread();
    app.start_background();
    let (_, admin) = login(&app.router).await;
    ok(
        &app,
        Method::POST,
        "/admin/users",
        &admin,
        Some(json!({"name": "kid", "password": "battery staple"})),
    )
    .await;
    let (_, kid_token) = login_as(&app, "kid", "battery staple", "kid-tablet").await;
    let store = app.store().unwrap();
    let kid = UserRepo::by_name(store, "kid").unwrap().unwrap().id;
    let library = LibraryRepo::create(
        store,
        NewLibrary {
            name: "Films".into(),
            kind: LibraryKind::Movies,
            roots: vec![tmp.path().join("media")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let film = ItemRepo::upsert_batch(
        store,
        vec![ItemUpsert {
            library,
            kind: ItemKind::Movie,
            parent: None,
            existing: None,
            logical_key: "film".into(),
            content_key: "film".into(),
            title: "Example Film".into(),
            original_title: None,
            sort_title: "example film".into(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }],
    )
    .unwrap()[0];
    Lab {
        app,
        admin,
        kid,
        kid_token,
        film,
        tmp,
    }
}

impl Lab {
    /// Puts it into the development folder and looks at it.
    async fn check(&self, token: Option<&str>, file: Vec<u8>) -> (StatusCode, Value) {
        let dir = self.tmp.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("p.wasm"), file).unwrap();
        let body = Some(json!({"source": "development", "plugin": "test-plugin"}));
        let uri = "/swiftly/v1/admin/plugins/check";
        call(&self.app.router, Method::POST, uri, token, body).await
    }

    /// Installs it and switches it on.
    async fn on(&self, file: Vec<u8>) {
        let (st, q) = self.check(Some(&self.admin), file).await;
        assert_eq!(st, StatusCode::OK, "{q}");
        let yes = json!({"ticket": q["ticket"], "sha256": q["sha256"]});
        let v = ok(
            &self.app,
            Method::POST,
            "/admin/plugins",
            &self.admin,
            Some(yes),
        )
        .await;
        let path = format!("/admin/plugins/{}", v["id"].as_str().unwrap());
        let on = Some(json!({"enabled": true}));
        ok(&self.app, Method::PATCH, &path, &self.admin, on).await;
    }

    /// The kid starts the film and stops it.
    async fn plays(&self) {
        for uri in ["/Sessions/Playing", "/Sessions/Playing/Stopped"] {
            let body = Some(json!({"ItemId": self.film.to_string(), "PositionTicks": 0}));
            let kid = Some(self.kid_token.as_str());
            let (st, _) = super::livetv::raw(&self.app.router, Method::POST, uri, kid, body).await;
            assert!(st.is_success(), "{st}");
        }
    }

    /// The kid watches the film; the answers the plugin got, oldest first.
    async fn watched(&self, lines: usize) -> Vec<String> {
        self.plays().await;
        for _ in 0..200 {
            let v = ok(&self.app, Method::GET, "/admin/plugins", &self.admin, None).await;
            let log = v["plugins"][0]["log"].as_array().unwrap().clone();
            if log.len() >= lines {
                let text = |l: &Value| l["text"].as_str().unwrap().to_owned();
                return log.iter().rev().map(text).collect();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the plugin heard nothing");
    }
}

fn act(action: Value) -> Value {
    json!({"op": "action", "action": action})
}

fn all_rights() -> Value {
    let mut m = wasm::manifest();
    m["rights"] = json!(["played", "tags", "collections", "notify"]);
    m
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_acts_for_the_person_and_the_title_of_the_event_alone() {
    let l = lab().await;
    let store = l.app.store().unwrap();
    // Somebody's rules hide or open titles by these two tags.
    let mut p: Policy = UserRepo::get(store, l.kid).unwrap().unwrap().policy;
    p.blocked_tags = vec!["adult".into()];
    UserRepo::set_policy(store, l.kid, p).unwrap();
    l.on(wasm::asks(
        &all_rights(),
        &[
            act(json!({"type": "mark_played"})),
            act(json!({"type": "add_tag", "tag": "Seen"})),
            act(json!({"type": "add_tag", "tag": "Adult"})),
            act(json!({"type": "remove_tag", "tag": "ADULT "})),
            act(json!({"type": "add_to_collection", "collection": "Watched"})),
            act(json!({"type": "add_to_collection", "collection": "watched"})),
            act(json!({"type": "notify", "text": "Well\n\u{202e}done"})),
        ],
    ))
    .await;
    let log = l.watched(7).await;
    let fine = "{'ok':true}";
    assert_eq!(
        [&log[0], &log[1], &log[4], &log[5], &log[6]],
        [fine; 5],
        "{log:?}"
    );
    assert!(
        log[2].contains("not_allowed") && log[3].contains("not_allowed"),
        "{log:?}"
    );

    let played = |who: Id| {
        engine_domain::UserItemDataRepo::get(store, who, "film")
            .unwrap()
            .is_some_and(|d| d.played)
    };
    let alice = UserRepo::by_name(store, "alice").unwrap().unwrap().id;
    assert!(played(l.kid) && !played(alice));
    assert_eq!(MetaRepo::values(store, l.film, "tag").unwrap(), ["Seen"]);
    let sets = MetaRepo::collections_of(store, l.film).unwrap();
    assert_eq!(
        sets.iter().map(|s| s.1.as_str()).collect::<Vec<_>>(),
        ["Watched"]
    );
    let inbox = |v: Value| v["notices"].as_array().unwrap().clone();
    let kids = inbox(ok(&l.app, Method::GET, "/me/notices", &l.kid_token, None).await);
    assert_eq!(kids.len(), 1);
    assert_eq!(kids[0]["event"], "plugin_message");
    assert_eq!(
        kids[0]["text"],
        json!({"title": "Test", "sub": "Well done"})
    );
    assert!(inbox(ok(&l.app, Method::GET, "/me/notices", &l.admin, None).await).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_person_may_not_see_or_do_a_plugin_can_not_do_for_them() {
    let l = lab().await;
    let store = l.app.store().unwrap();
    l.on(wasm::asks(
        &all_rights(),
        &[act(json!({"type": "mark_played"}))],
    ))
    .await;
    assert_eq!(l.watched(1).await, ["{'ok':true}"]);
    let core = l.app.core.as_ref().unwrap();
    let mut p = UserRepo::get(store, l.kid).unwrap().unwrap().policy;
    p.is_disabled = true;
    UserRepo::set_policy(store, l.kid, p.clone()).unwrap();
    assert!(core.plugin_played(l.kid, l.film, false).is_err());
    p.is_disabled = false;
    p.blocked_tags = vec!["seen".into()];
    core.plugin_tag(l.film, "Seen", true).unwrap();
    UserRepo::set_policy(store, l.kid, p).unwrap();
    assert!(core.plugin_played(l.kid, l.film, false).is_err());
    assert!(core.plugin_tag(l.film, "seen", false).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_writes_at_most_twenty_messages_an_hour() {
    let l = lab().await;
    let say = act(json!({"type": "notify", "text": "again"}));
    let many: Vec<Value> = std::iter::repeat_n(say, 15).collect();
    l.on(wasm::asks(&all_rights(), &many)).await;
    l.watched(15).await;
    // The server takes a second stop within two seconds for the first one.
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let log = l.watched(30).await;
    let through = log.iter().filter(|t| *t == "{'ok':true}").count();
    assert_eq!(through, 20, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_administrator_gets_anywhere_near_a_plugin() {
    let l = lab().await;
    let file = || wasm::raw(&wasm::manifest(), "(i32.const 0)");
    assert_eq!(l.check(None, file()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        l.check(Some(&l.kid_token), file()).await.0,
        StatusCode::FORBIDDEN
    );
    let (_, q) = l.check(Some(&l.admin), file()).await;
    let yes = json!({"ticket": q["ticket"], "sha256": q["sha256"]});
    for (method, path, body) in [
        (Method::GET, "", None),
        (Method::POST, "", Some(yes)),
        (
            Method::POST,
            "/check",
            Some(json!({"source": "development", "plugin": "test-plugin"})),
        ),
        (Method::GET, "/catalog", None),
        (
            Method::POST,
            "/sources",
            Some(json!({"address": "https://127.0.0.1/x"})),
        ),
        (Method::DELETE, "/sources/development", None),
        (
            Method::PATCH,
            "/test-plugin",
            Some(json!({"enabled": true})),
        ),
        (Method::DELETE, "/test-plugin", None),
    ] {
        let uri = format!("/swiftly/v1/admin/plugins{path}");
        let r = &l.app.router;
        let (st, _) = call(r, method.clone(), &uri, Some(&l.kid_token), body.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path}");
        let (st, _) = call(r, method.clone(), &uri, None, body).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    let v = ok(&l.app, Method::GET, "/admin/plugins", &l.admin, None).await;
    assert_eq!(v, json!({"plugins": []}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_plugin_is_on_the_health_board_until_it_is_gone() {
    let l = lab().await;
    l.on(wasm::raw(&wasm::manifest(), "unreachable")).await;
    let board = || async {
        let v = ok(&l.app, Method::GET, "/system/health", &l.admin, None).await;
        v.to_string().contains("plugin_test-plugin")
    };
    assert!(!board().await);
    for _ in 0..3 {
        l.plays().await;
        tokio::time::sleep(Duration::from_millis(2_100)).await;
    }
    for _ in 0..200 {
        if board().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(board().await);
    let path = "/admin/plugins/test-plugin";
    ok(&l.app, Method::DELETE, path, &l.admin, None).await;
    assert!(!board().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_sees_the_sources_and_can_take_ours_away() {
    let l = lab().await;
    let admin = |m, path: &'static str, body| ok(&l.app, m, path, &l.admin, body);
    l.check(
        Some(&l.admin),
        wasm::raw(&wasm::manifest(), "(i32.const 0)"),
    )
    .await;
    let uri = "/swiftly/v1/admin/plugins/sources";
    let home = Some(json!({"address": "https://192.168.1.2/index.json"}));
    let (st, v) = call(&l.app.router, Method::POST, uri, Some(&l.admin), home).await;
    assert_eq!(
        (st, &v["code"], &v["number"]),
        (
            StatusCode::CONFLICT,
            &json!("plugin_no_list"),
            &json!("E816")
        )
    );
    // The id is made from the address of our list, so this test needs no internet.
    let own = "/admin/plugins/sources/OWN";
    ok(
        &l.app,
        Method::DELETE,
        &own.replace(
            "OWN",
            &engine_plugins::source_id(engine_plugins::source::OWN),
        ),
        &l.admin,
        None,
    )
    .await;
    let c = admin(Method::GET, "/admin/plugins/catalog", None).await;
    let s = c["sources"].as_array().unwrap();
    assert_eq!((s.len(), &s[0]["id"]), (1, &json!("development")));
    assert_eq!(
        (&s[0]["plugins"][0]["state"], &s[0]["plugins"][0]["about"]),
        (&json!("new"), &json!("Does one thing."))
    );
}

/// Does the kid get to see this film?
async fn kid_sees(app: &App, token: &str, film: Id) -> bool {
    let uri = format!("/swiftly/v1/items/{film}");
    let (st, _) = call(&app.router, Method::GET, &uri, Some(token), None).await;
    assert!(st == StatusCode::OK || st == StatusCode::NOT_FOUND, "{st}");
    st == StatusCode::OK
}

fn block(store: &engine_db::Store, who: Id, tag: &str) {
    let mut p = UserRepo::get(store, who).unwrap().unwrap().policy;
    p.blocked_tags = vec![tag.into()];
    UserRepo::set_policy(store, who, p).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_of_a_plugin_stays_beside_the_ones_that_come_later() {
    let l = lab().await;
    let store = l.app.store().unwrap();
    block(store, l.kid, "horror");
    l.on(wasm::asks(
        &all_rights(),
        &[act(json!({"type": "add_tag", "tag": "Seen"}))],
    ))
    .await;
    assert_eq!(l.watched(1).await, ["{'ok':true}"]);
    assert!(kid_sees(&l.app, &l.kid_token, l.film).await);
    let tags = || {
        let mut t = MetaRepo::values(store, l.film, "tag").unwrap();
        t.sort();
        t
    };
    let comes = |tags: &[&str]| {
        let patch = engine_domain::MetaPatch {
            tags: Some(tags.iter().map(|t| (*t).to_owned()).collect()),
            ..Default::default()
        };
        MetaRepo::apply_meta(store, l.film, patch, 5).unwrap();
    };
    comes(&["horror"]);
    assert_eq!(tags(), ["Seen", "horror"]);
    assert!(!kid_sees(&l.app, &l.kid_token, l.film).await);
    // What the files say goes when they no longer say it; what the plugin said stays.
    comes(&["Old"]);
    assert_eq!(tags(), ["Old", "Seen"]);
    let core = l.app.core.as_ref().unwrap();
    core.plugin_tag(l.film, "old", false).unwrap();
    assert_eq!(tags(), ["Old", "Seen"], "not a tag of a plugin");
    core.plugin_tag(l.film, "seen", false).unwrap();
    assert_eq!(tags(), ["Old"]);
    comes(&["Old"]);
    assert_eq!(tags(), ["Old"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_film_tagged_as_it_comes_in_still_takes_everything_else() {
    if !super::arr1::have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let l = lab().await;
    let mut m = all_rights();
    m["events"] = json!(["item_added"]);
    let new = act(json!({"type": "add_tag", "tag": "New"}));
    l.on(wasm::asks(&m, &[new])).await;
    let store = l.app.store().unwrap();
    block(store, l.kid, "horror");
    let dir = l.tmp.path().join("media/Dark Film (2020)");
    super::arr1::clip(&dir.join("Dark Film (2020).mkv"));
    let nfo = |genre: &str| {
        let text = format!("<movie><title>Dark Film</title><genre>{genre}</genre></movie>");
        std::fs::write(dir.join("movie.nfo"), text).unwrap();
    };
    nfo("Drama");
    let libraries = LibraryRepo::list(store).unwrap();
    for lib in &libraries {
        let uri = format!("/swiftly/v1/libraries/{}/scan", lib.id);
        let (st, _) = call(&l.app.router, Method::POST, &uri, Some(&l.admin), None).await;
        assert_eq!(st, StatusCode::ACCEPTED);
    }
    let film = || {
        let q = engine_domain::ItemQuery {
            kinds: vec![ItemKind::Movie],
            ..Default::default()
        };
        let all = ItemRepo::query(store, &q);
        all.unwrap()
            .items
            .iter()
            .find(|i| i.title == "Dark Film")
            .map(|i| i.id)
    };
    let both = |genre: &'static str| {
        let film = &film;
        async move {
            let mut last = (vec![], vec![]);
            for _ in 0..600 {
                if let Some(id) = film() {
                    let of = |kind| MetaRepo::values(store, id, kind).unwrap();
                    last = (of("tag"), of("genre"));
                    if last.0 == ["New"] && last.1 == [genre] {
                        return id;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("only {last:?}");
        }
    };
    let id = both("Drama").await;
    // And again when the file changes later.
    nfo("Comedy");
    let uri = format!("/swiftly/v1/admin/items/{id}/refresh");
    let (st, v) = call(
        &l.app.router,
        Method::POST,
        &uri,
        Some(&l.admin),
        Some(json!({})),
    )
    .await;
    assert!(st.is_success(), "{st} {v}");
    both("Comedy").await;
    // Nothing is locked: a tag that hides it for the kid still comes in.
    assert!(kid_sees(&l.app, &l.kid_token, id).await);
    let patch = engine_domain::MetaPatch {
        tags: Some(vec!["horror".into()]),
        ..Default::default()
    };
    MetaRepo::apply_meta(store, id, patch, 5).unwrap();
    assert!(!kid_sees(&l.app, &l.kid_token, id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_makes_at_most_a_hundred_collections_an_hour() {
    let l = lab().await;
    for round in 0..6 {
        let mut m = all_rights();
        m["version"] = json!(format!("1.{round}"));
        let many: Vec<Value> = (0..20)
            .map(|n| {
                act(json!({"type": "add_to_collection", "collection": format!("Set {round} {n}")}))
            })
            .collect();
        l.on(wasm::asks(&m, &many)).await;
        l.watched((20 * (round + 1)).min(100)).await;
        tokio::time::sleep(Duration::from_millis(2_100)).await;
    }
    let sets = MetaRepo::collections_of(l.app.store().unwrap(), l.film).unwrap();
    assert_eq!(sets.len(), 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_of_a_plugin_opens_no_title_until_a_person_sets_it() {
    let l = lab().await;
    let store = l.app.store().unwrap();
    let core = l.app.core.as_ref().unwrap();
    core.plugin_tag(l.film, "Family", true).unwrap();
    let mut p = UserRepo::get(store, l.kid).unwrap().unwrap().policy;
    p.allowed_tags = vec!["family".into()];
    UserRepo::set_policy(store, l.kid, p).unwrap();
    let kid = UserRepo::get(store, l.kid).unwrap().unwrap();
    let listed = || {
        let q = engine_domain::ItemQuery {
            kinds: vec![ItemKind::Movie],
            visibility: kid.policy.visibility(),
            ..Default::default()
        };
        !ItemRepo::query(store, &q).unwrap().items.is_empty()
    };
    let many = || {
        let all = ItemRepo::inherited_tags_many(store, &[l.film]).unwrap();
        kid.policy.tags_allow(&all[&l.film])
    };
    assert!(!kid_sees(&l.app, &l.kid_token, l.film).await);
    assert!(!listed() && !many());
    // An app sends the whole title when only its name changes: that sets no tag.
    let uri = format!("/Items/{}", l.film);
    for name in ["Another Name", "Another Name"] {
        let body = Some(json!({"Name": name, "Tags": ["Family"], "Genres": []}));
        let (st, v) = call(&l.app.router, Method::POST, &uri, Some(&l.admin), body).await;
        assert!(st.is_success(), "{st} {v}");
    }
    let body = Some(json!({"Name": "Another Name", "Tags": ["Family", "Mine"]}));
    let (st, v) = call(&l.app.router, Method::POST, &uri, Some(&l.admin), body).await;
    assert!(st.is_success(), "{st} {v}");
    assert!(!kid_sees(&l.app, &l.kid_token, l.film).await);
    assert!(!listed() && !many());
    // Taken away and set again by a person.
    let uri = format!("/swiftly/v1/admin/items/{}", l.film);
    for tags in [json!([]), json!(["Family"])] {
        let body = Some(json!({"tags": tags}));
        let (st, v) = call(&l.app.router, Method::PATCH, &uri, Some(&l.admin), body).await;
        assert!(st.is_success(), "{st} {v}");
    }
    assert!(kid_sees(&l.app, &l.kid_token, l.film).await);
    assert!(listed() && many());
    // Now it is not the plugin's any more.
    let mut p = kid.policy.clone();
    p.allowed_tags = vec![];
    UserRepo::set_policy(store, l.kid, p).unwrap();
    core.plugin_tag(l.film, "Family", false).unwrap();
    assert_eq!(MetaRepo::values(store, l.film, "tag").unwrap(), ["Family"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_of_a_plugin_has_the_limits_of_one_by_hand() {
    let l = lab().await;
    let core = l.app.core.as_ref().unwrap();
    for wrong in ["", " ", "a\u{1}b", &"x".repeat(101)] {
        assert!(core.plugin_tag(l.film, wrong, true).is_err(), "{wrong:?}");
    }
    for n in 0..10 {
        core.plugin_tag(l.film, &format!("Tag {n}"), true).unwrap();
    }
    assert!(core.plugin_tag(l.film, "one more", true).is_err());
    core.plugin_tag(l.film, "tag 1", false).unwrap();
    core.plugin_tag(l.film, "one more", true).unwrap();
    core.plugin_tag(l.film, "one more", false).unwrap();
    // Ten places are left for people, however full the title is.
    let by_hand: Vec<String> = (0..30).map(|n| format!("Mine {n}")).collect();
    let uri = format!("/swiftly/v1/admin/items/{}", l.film);
    let body = Some(json!({"tags": by_hand}));
    let (st, v) = call(&l.app.router, Method::PATCH, &uri, Some(&l.admin), body).await;
    assert!(st.is_success(), "{st} {v}");
    assert!(core.plugin_tag(l.film, "one more", true).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_added_to_many_episodes_is_not_the_plugins_any_more() {
    let l = lab().await;
    let store = l.app.store().unwrap();
    let core = l.app.core.as_ref().unwrap();
    let library = ItemRepo::by_id(store, l.film).unwrap().unwrap().library_id;
    let add = |kind, parent: Option<Id>, key: &str| {
        ItemRepo::upsert_batch(
            store,
            vec![ItemUpsert {
                library,
                kind,
                parent: parent.map(engine_domain::ParentRef::Existing),
                existing: None,
                logical_key: key.into(),
                content_key: key.into(),
                title: key.into(),
                original_title: None,
                sort_title: key.into(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![],
            }],
        )
        .unwrap()[0]
    };
    let series = add(ItemKind::Series, None, "series");
    let season = add(ItemKind::Season, Some(series), "season");
    let episode = add(ItemKind::Episode, Some(season), "episode");
    core.plugin_tag(episode, "Family", true).unwrap();
    core.plugin_tag(episode, "Other", true).unwrap();
    let mut p = Policy::default();
    let allows = |p: &Policy| p.tags_allow(&ItemRepo::inherited_tags(store, episode).unwrap());
    let uri = format!("/swiftly/v1/admin/items/{season}/episodes");
    for (tag, open) in [("Mine", false), ("family", true)] {
        let body = Some(json!({"ids": [episode.to_string()], "tags": {"add": [tag]}}));
        let (st, v) = call(&l.app.router, Method::PATCH, &uri, Some(&l.admin), body).await;
        assert!(st.is_success(), "{st} {v}");
        p.allowed_tags = vec!["family".into()];
        assert_eq!(allows(&p), open, "{tag}");
    }
    p.allowed_tags = vec!["other".into()];
    assert!(!allows(&p));
}
