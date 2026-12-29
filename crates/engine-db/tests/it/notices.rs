//! Notices (migration 0032) against a real database: the shared `NoticeRepo` contract, the user
//! delete that takes the inbox with it, and the followers of a series.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::{DbOptions, Store};
use engine_domain::notice::{NewNotice, NoticeRepo};
use engine_domain::{Id, NewUser, NotifyEvent, Policy, UserRepo};

fn user(s: &Store, name: &str) -> Id {
    UserRepo::create(
        s,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
    .id
}

#[test]
fn the_database_follows_the_contract() {
    let s = Store::new();
    let (a, b) = (user(&s, "ann"), user(&s, "bob"));
    crate::notice_contract::contract(&s, a, b);
}

#[test]
fn deleting_a_user_takes_the_inbox_along() {
    let s = Store::new();
    let a = user(&s, "ann");
    s.insert(&NewNotice {
        user_id: a,
        event: NotifyEvent::NewEpisode,
        item_id: None,
        request_id: None,
        issue_id: None,
        args: serde_json::json!({}),
        created_at: 1,
    })
    .unwrap();
    s.db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute("DELETE FROM user WHERE id = ?1", [a.as_bytes().as_slice()])
                .unwrap();
            Ok(())
        })
        .unwrap();
    assert!(s.list_recent(a, 10).unwrap().is_empty());
}

#[test]
fn a_push_put_off_while_the_clock_ran_ahead_is_due() {
    let s = Store::new();
    let a = user(&s, "ann");
    crate::notice_contract::push_clock_contract(&s, a);
}

#[test]
fn the_way_to_a_phone_follows_the_contract() {
    let s = Store::new();
    let (a, b) = (user(&s, "ann"), user(&s, "bob"));
    crate::notice_contract::push_contract(&s, a, b);
}

/// However a sign-in ends (signed out, removed by an admin, replaced, idle, the account deleted),
/// its app installation and everything that waits for that phone go with it.
#[test]
fn the_end_of_a_sign_in_ends_its_notices() {
    use engine_domain::notice::{DevicePush, NoticeDevice};
    use engine_domain::{Device, DeviceRepo};
    let s = Store::new();
    let a = user(&s, "ann");
    let sign_in = |n: u8, seen: i64| {
        let id = Id::from_bytes([n; 16]);
        DeviceRepo::replace_on_login(
            &s,
            Device {
                id,
                user_id: a,
                device_id: "phone".into(),
                name: "iPhone".into(),
                app: "Swiftly Player".into(),
                app_version: "1".into(),
                token_hash: format!("session-{n}"),
                created_at: seen,
                last_seen_at: seen,
                last_ip: None,
                pin_login: false,
            },
        )
        .unwrap();
        id
    };
    let register = |n: u8, session: Id| {
        s.add_device(&NoticeDevice {
            id: Id::from_bytes([n; 16]),
            user_id: a,
            platform: "ios".into(),
            app: "ios-player".into(),
            name: "iPhone".into(),
            token_hash: format!("notice-{n}"),
            created_at: 5,
            last_seen_at: 5,
            lang: None,
            session_id: Some(session),
            push: Some(DevicePush {
                handle: "h".into(),
                key: "k".into(),
                set_at: 5,
            }),
            delivered_upto: 0,
            delivered_at: None,
        })
        .unwrap();
    };
    let note = |at| {
        let n = s
            .insert(&NewNotice {
                user_id: a,
                event: NotifyEvent::NewEpisode,
                item_id: None,
                request_id: None,
                issue_id: None,
                args: serde_json::json!({}),
                created_at: at,
            })
            .unwrap()
            .unwrap();
        s.queue_push(a, n.id, at, at).unwrap()
    };
    let gone = || s.devices(a).unwrap().is_empty() && s.next_push_after(0).unwrap().is_none();

    let one = sign_in(1, 10);
    register(1, one);
    // The app registers again with the same sign-in: one row, not two pushes.
    register(2, one);
    assert_eq!(s.devices(a).unwrap().len(), 1);
    assert_eq!(
        s.device_by_session(one).unwrap().unwrap().id,
        Id::from_bytes([2; 16])
    );
    assert_eq!(note(20), 1);
    DeviceRepo::delete(&s, one).unwrap();
    assert!(gone(), "signed out");

    let two = sign_in(2, 10);
    register(3, two);
    assert_eq!(note(21), 1);
    let three = sign_in(3, 10);
    assert!(gone(), "a new sign-in of the same phone");

    register(4, three);
    assert_eq!(note(22), 1);
    // The row itself was not seen for long, but the app's session was used.
    assert_eq!(s.prune_devices_before(10).unwrap(), 0);
    DeviceRepo::prune_idle_before(&s, 11).unwrap();
    assert!(gone(), "idle for 90 days");

    let four = sign_in(4, 10);
    register(5, four);
    assert_eq!(note(23), 1);
    DeviceRepo::delete_for_user(&s, a, None).unwrap();
    UserRepo::delete(&s, a).unwrap();
    assert!(gone(), "account deleted");
}

/// Installations from before 0052 belong to no sign-in, so nothing would ever end their notices:
/// the migration removes them. No app had used the route yet.
#[test]
fn migration_0052_leaves_no_installation_without_a_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    s.db().close();
    let c = rusqlite::Connection::open(&path).unwrap();
    // Back to what 0051 left behind, with one old installation.
    c.execute_batch(
        "PRAGMA foreign_keys = OFF; DROP TABLE notice_push; DROP TABLE notice_device; \
         CREATE TABLE notice_device (id BLOB NOT NULL PRIMARY KEY, \
           user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE, platform TEXT NOT NULL, \
           app TEXT NOT NULL, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, \
           created_at INTEGER NOT NULL, last_seen_at INTEGER NOT NULL) STRICT; \
         INSERT INTO notice_device VALUES (x'01010101010101010101010101010101', x'02020202020202020202020202020202', 'ios', 'ios-player', 'iPhone', 'hash', 1, 1); \
         PRAGMA user_version = 51;",
    )
    .unwrap();
    drop(c);
    let s = Store::open(&path, DbOptions::default()).unwrap();
    assert_eq!(s.device_by_token("hash").unwrap(), None);
    s.db().close();
}

/// Whose request or issue it is and which items of the library it speaks of, for every kind at once.
#[test]
fn the_subjects_of_notices_are_their_owner_and_their_copies() {
    use engine_domain::issues::{Issue, IssueComment, IssueRepo, IssueStatus, IssueType};
    use engine_domain::music_requests::{MusicRequest, MusicRequestKind, MusicRequestRepo};
    use engine_domain::requests::{Request, RequestKind, RequestRepo, RequestState};
    use engine_domain::{
        Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, Provider,
    };
    let s = Store::new();
    let (a, b) = (user(&s, "ann"), user(&s, "bob"));
    let id = |n: u8| Id::from_bytes([n; 16]);
    let library = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "All".into(),
            kind: LibraryKind::Movies,
            roots: vec!["/media/all".into()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let item = |kind, name: &str, provider, external: &str| {
        let up = ItemUpsert {
            library,
            kind,
            parent: None,
            existing: None,
            logical_key: name.into(),
            content_key: name.into(),
            title: name.into(),
            original_title: None,
            sort_title: name.into(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![(provider, external.to_owned())],
            files: vec![],
        };
        ItemRepo::upsert_batch(&s, vec![up]).unwrap()[0]
    };
    let film = item(ItemKind::Movie, "film", Provider::Tmdb, "7");
    let again = item(ItemKind::Movie, "film 2", Provider::Tmdb, "7");
    let series = item(ItemKind::Series, "series", Provider::Tvdb, "8");
    // The same number is another title for a series.
    let same = item(ItemKind::Series, "other", Provider::Tmdb, "7");
    let mbid = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
    let album = item(
        ItemKind::Album,
        "album",
        Provider::MusicBrainzReleaseGroup,
        mbid,
    );
    // Missing ones count: they may be closed to the person.
    ItemRepo::mark_missing(&s, &[again], 5).unwrap();
    let request = |n: u8, kind, tmdb, tvdb| {
        RequestRepo::insert(
            &s,
            &Request {
                id: id(n),
                user_id: a,
                kind,
                is_4k: false,
                tmdb_id: tmdb,
                tvdb_id: tvdb,
                title: "x".into(),
                year: None,
                poster: None,
                state: RequestState::Approved,
                approved_by: None,
                arr_service_id: None,
                arr_id: None,
                profile_id: None,
                root_folder: None,
                tags: vec![],
                series_type: None,
                language_profile_id: None,
                progress: None,
                created_at: 1,
                updated_at: 1,
                error: None,
                seasons: vec![],
            },
        )
        .unwrap();
    };
    request(1, RequestKind::Movie, Some(7), None);
    request(2, RequestKind::Tv, None, Some(8));
    MusicRequestRepo::insert_unique(
        &s,
        &MusicRequest {
            id: id(3),
            user_id: b,
            kind: MusicRequestKind::Album,
            mbid: mbid.into(),
            title: "x".into(),
            artist: None,
            state: RequestState::Approved,
            approved_by: None,
            created_at: 1,
            updated_at: 1,
            error: None,
        },
    )
    .unwrap();
    IssueRepo::insert(
        &s,
        &Issue {
            id: id(4),
            user_id: b,
            kind: RequestKind::Tv,
            tmdb_id: 7,
            title: "x".into(),
            poster: None,
            issue_type: IssueType::Video,
            status: IssueStatus::Open,
            season: 0,
            episode: 0,
            modified_by: None,
            created_at: 1,
            updated_at: 1,
        },
        &IssueComment {
            id: id(5),
            issue_id: id(4),
            user_id: b,
            message: "x".into(),
            created_at: 1,
            updated_at: 1,
        },
    )
    .unwrap();
    let note =
        |request: Option<u8>, issue: Option<u8>| s.insert_notice(a, request.map(id), issue.map(id));
    let n = [
        note(Some(1), None),
        note(Some(2), None),
        note(Some(3), None),
        note(None, Some(4)),
        note(Some(99), None),
    ];
    let got = s.notice_subjects(&n).unwrap();
    let of = |i: usize| {
        let x = &got[&n[i]];
        let mut copies = x.copies.clone();
        copies.sort_unstable();
        (x.owner, copies)
    };
    let mut films = vec![film, again];
    films.sort_unstable();
    assert_eq!(of(0), (a, films));
    assert_eq!(of(1), (a, vec![series]));
    assert_eq!(of(2), (b, vec![album]));
    assert_eq!(of(3), (b, vec![same]));
    assert!(!got.contains_key(&n[4]), "the request is gone");
}

trait InsertNotice {
    fn insert_notice(&self, user: Id, request: Option<Id>, issue: Option<Id>) -> i64;
}

impl InsertNotice for Store {
    fn insert_notice(&self, user: Id, request_id: Option<Id>, issue_id: Option<Id>) -> i64 {
        NoticeRepo::insert(
            self,
            &NewNotice {
                user_id: user,
                event: NotifyEvent::RequestApproved,
                item_id: None,
                request_id,
                issue_id,
                args: serde_json::json!({}),
                created_at: 1,
            },
        )
        .unwrap()
        .unwrap()
        .id
    }
}

/// Reading the tags of many titles gives each the same as asking for it alone.
#[test]
fn inherited_tags_of_many_are_those_of_each() {
    use engine_domain::meta::{MetaPatch, MetaRepo};
    use engine_domain::{
        Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, ParentRef,
    };
    let s = Store::new();
    let library = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            roots: vec!["/media/shows".into()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let row = |kind, name: &str, parent| ItemUpsert {
        library,
        kind,
        parent,
        existing: None,
        logical_key: name.into(),
        content_key: name.into(),
        title: name.into(),
        original_title: None,
        sort_title: name.into(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    let ids = ItemRepo::upsert_batch(
        &s,
        vec![
            row(ItemKind::Series, "a", None),
            row(ItemKind::Season, "b", Some(ParentRef::InBatch(0))),
            row(ItemKind::Episode, "c", Some(ParentRef::InBatch(1))),
            row(ItemKind::Series, "d", None),
        ],
    )
    .unwrap();
    for (i, tag) in [(0, "one"), (1, "two"), (2, "three")] {
        let patch = MetaPatch {
            tags: Some(vec![tag.into()]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&s, ids[i], patch, 1).unwrap();
    }
    let many = s.inherited_tags_many(&ids).unwrap();
    assert_eq!(many.len(), 3, "the last has none");
    for id in ids {
        let mut one = s.inherited_tags(id).unwrap();
        let mut got = many.get(&id).cloned().unwrap_or_default();
        one.sort();
        got.sort();
        assert_eq!(got, one);
    }
}

/// A clock that is wrong never makes a number go back or come twice. Once it is right, the numbers are
/// past all that were given out before.
#[test]
fn a_notice_number_follows_the_clock_and_only_grows() {
    let s = Store::new();
    let a = user(&s, "ann");
    let put = |at| {
        s.insert(&NewNotice {
            user_id: a,
            event: NotifyEvent::NewEpisode,
            item_id: None,
            request_id: None,
            issue_id: None,
            args: serde_json::json!({}),
            created_at: at,
        })
        .unwrap()
        .unwrap()
        .id
    };
    let now = 1_800_000_000_000;
    // No clock at the start, right, twice in a millisecond, back to 1970, right again.
    let ids = [0, now, now, 5, now + 1_000].map(put);
    assert_eq!(ids, [1, now, now + 1, now + 2, now + 1_000]);
    // Nor when all are gone.
    s.prune_before(i64::MAX).unwrap();
    assert_eq!(put(6), now + 1_001);
}
