//! What a database of Jellyfin 10.11 carries besides people and marks: what somebody wrote by hand, and who is
//! signed in. The whole way with the apps: `engine-server/tests/it/switch_over.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::jf12::{engine, fixture, opts};
use engine_db::Store;
use engine_domain::{DeviceRepo, Id, ItemRepo, MetaRepo, UserRepo};
use engine_import::{Report, run};
use rusqlite::Connection;

const ALPHA: &str = "B1325A4E-D12A-8BDE-052C-E8E3F1A06F71";
const BETA: &str = "441A2697-FA5F-F26C-C141-E51EF3195B82";

fn item(store: &Store, title: &str) -> engine_domain::ItemRow {
    let rows = store.db().read_blocking(|c| {
        let mut st = c.prepare("SELECT id FROM item WHERE title = ?1").unwrap();
        let ids: Vec<Vec<u8>> = st
            .query_map([title], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        Ok(ids)
    });
    let id: [u8; 16] = rows.unwrap().remove(0).try_into().unwrap();
    ItemRepo::by_id(store, Id::from_bytes(id)).unwrap().unwrap()
}

/// A locked film, one with a single locked field, and one that only has texts.
fn write(path: &std::path::Path) -> Connection {
    let c = Connection::open(path).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute(
        "UPDATE BaseItems SET IsLocked = 1, Name = 'Alpha, mein Film', Overview = ' Von mir. ', Genres = 'Krimi|krimi|Familie', Tags = 'Oma', ForcedSortName = '001 Alpha' WHERE Id = ?1",
        [ALPHA],
    )
    .unwrap();
    c.execute(
        "UPDATE BaseItems SET Overview = 'Auch von mir', Genres = 'Drama' WHERE Id = ?1",
        [BETA],
    )
    .unwrap();
    c.execute(
        "INSERT INTO BaseItemMetadataFields(Id, ItemId) VALUES (6, ?1)",
        [BETA],
    )
    .unwrap();
    c.execute(
        "UPDATE BaseItems SET Overview = 'From a provider' WHERE Type LIKE '%TV.Series'",
        [],
    )
    .unwrap();
    c
}

fn take(store: &Store, path: &std::path::Path, dry: bool) -> Report {
    run(store, path, &opts(dry)).unwrap()
}

#[test]
fn what_somebody_wrote_by_hand_stays_and_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    write(&path);
    let (store, _) = engine();
    assert_eq!(take(&store, &path, true).own, 2);
    assert_eq!(item(&store, "Alpha Film").overview, None);

    assert_eq!(take(&store, &path, false).own, 2);
    let a = item(&store, "Alpha, mein Film");
    assert_eq!(a.overview.as_deref(), Some("Von mir."));
    assert_eq!(a.sort_title, "001 alpha");
    assert_eq!(
        MetaRepo::values(&store, a.id, "genre").unwrap(),
        ["Krimi", "Familie"]
    );
    assert_eq!(MetaRepo::values(&store, a.id, "tag").unwrap(), ["Oma"]);
    for f in ["title", "sort_title", "overview", "genres", "tags"] {
        assert!(
            a.locked_fields.iter().any(|l| l == f),
            "{f}: {:?}",
            a.locked_fields
        );
    }
    // An empty field over there is open here.
    assert!(!a.locked_fields.iter().any(|l| l == "studios"));
    let b = item(&store, "Beta Film");
    assert_eq!(b.overview.as_deref(), Some("Auch von mir"));
    assert_eq!(b.locked_fields, ["overview"]);
    let g = item(&store, "Gamma Show");
    assert!(g.overview.is_none() && g.locked_fields.is_empty());
}

/// The last word is the one said here.
#[test]
fn a_second_import_does_not_undo_an_edit_made_here() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    write(&path);
    let (store, _) = engine();
    take(&store, &path, false);
    let b = item(&store, "Beta Film").id;
    let patch = engine_domain::MetaPatch {
        overview: Some("Hier geschrieben".into()),
        ..Default::default()
    };
    MetaRepo::edit_meta(&store, b, patch, Vec::new(), 5).unwrap();
    assert_eq!(take(&store, &path, false).own, 0);
    assert_eq!(
        item(&store, "Beta Film").overview.as_deref(),
        Some("Hier geschrieben")
    );
}

fn sign_in(c: &Connection, user: &str, token: &str, device: &str) {
    c.execute(
        "INSERT INTO Devices(UserId, AccessToken, AppName, AppVersion, DeviceName, DeviceId, IsActive, DateCreated, DateModified, DateLastActivity) \
         VALUES (?1, ?2, 'App', '1', 'Phone', ?3, 1, '2026-01-01 10:00:00', '2026-01-01 10:00:00', datetime('now'))",
        [user, token, device],
    )
    .unwrap();
}

/// An account that was here before is an administrator's; over there somebody of that name was none.
#[test]
fn a_sign_in_never_opens_more_than_it_did() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = write(&path);
    sign_in(
        &c,
        "22222222-2222-4222-8222-222222222222",
        &"b".repeat(32),
        "bob",
    );
    // What no Jellyfin makes: short enough to guess, or no token at all.
    sign_in(&c, "11111111-1111-4111-8111-111111111111", "1234", "short");
    sign_in(&c, "11111111-1111-4111-8111-111111111111", "", "none");
    let (store, _) = engine();
    let policy = engine_domain::Policy {
        is_administrator: true,
        ..Default::default()
    };
    UserRepo::create(
        &store,
        engine_domain::NewUser {
            name: "bob".into(),
            password_hash: None,
            policy,
            now: 1,
        },
    )
    .unwrap();
    assert_eq!(take(&store, &path, false).devices, 0);
    assert!(DeviceRepo::list_seen_since(&store, 0).unwrap().is_empty());
}

#[test]
fn languages_and_subtitles_stay_as_each_person_had_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = Connection::open(&path).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute(
        "UPDATE Users SET AudioLanguagePreference = 'ger', SubtitleLanguagePreference = 'eng', SubtitleMode = 1, \
         EnableNextEpisodeAutoPlay = 0 WHERE Username = 'alice'",
        [],
    )
    .unwrap();
    drop(c);
    let (store, _) = engine();
    take(&store, &path, false);
    let of = |name: &str| {
        let all = UserRepo::list(&store).unwrap();
        all.into_iter().find(|u| u.name == name).unwrap()
    };
    let alice = of("alice");
    for (key, want) in [
        ("AudioLanguagePreference", serde_json::json!("ger")),
        ("SubtitleLanguagePreference", serde_json::json!("eng")),
        ("SubtitleMode", serde_json::json!("Always")),
        ("EnableNextEpisodeAutoPlay", serde_json::json!(false)),
    ] {
        assert_eq!(alice.config[key], want, "{key}");
    }
    assert_eq!(of("bob").config["SubtitleMode"], "Default");

    // What she changes here stays, also when the same folder is read again.
    let mut config = alice.config.clone();
    config["SubtitleMode"] = serde_json::json!("None");
    UserRepo::set_config(&store, alice.id, config).unwrap();
    take(&store, &path, false);
    assert_eq!(of("alice").config["SubtitleMode"], "None");
}

/// Bob's limits keep him from a title here as they did there, whatever somebody wrote on it by hand.
#[test]
fn what_was_written_by_hand_opens_no_title_to_a_child() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = write(&path);
    const BOB: &str = "22222222-2222-4222-8222-222222222222";
    for (q, v) in [
        // A rating of the house stands over the official one, and that one is by hand too.
        (
            "UPDATE BaseItems SET OfficialRating = 'FSK-12', CustomRating = 'FSK-18', InheritedParentalRatingValue = 18 WHERE Id = ?1",
            ALPHA,
        ),
        // Blocked by its tag; by hand is only a low rating.
        (
            "UPDATE BaseItems SET OfficialRating = 'FSK-6', InheritedParentalRatingValue = 6, Tags = 'Grusel' WHERE Id = ?1",
            BETA,
        ),
        (
            "INSERT INTO BaseItemMetadataFields(Id, ItemId) VALUES (8, ?1)",
            BETA,
        ),
        (
            "UPDATE Users SET MaxParentalRatingScore = 16 WHERE Id = ?1",
            BOB,
        ),
        (
            "UPDATE Preferences SET Value = 'Grusel' WHERE Kind = 0 AND UserId = ?1",
            BOB,
        ),
    ] {
        assert_eq!(c.execute(q, [v]).unwrap(), 1, "{q}");
    }
    drop(c);
    let (store, _) = engine();
    // So far only the provider's rating keeps him from it: the one by hand takes its place.
    store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE item SET official_rating = 'FSK-18' WHERE title = 'Beta Film'",
                    [],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    for round in 1..3 {
        take(&store, &path, false);
        let all = UserRepo::list(&store).unwrap();
        let bob = all.into_iter().find(|u| u.name == "bob").unwrap().policy;
        for title in ["Alpha, mein Film", "Beta Film"] {
            let i = item(&store, title);
            let tags = MetaRepo::values(&store, i.id, "tag").unwrap();
            let sees = bob.allows_external_title(i.kind, i.official_rating.as_deref())
                && bob.tags_allow(&tags);
            assert!(!sees, "{round} {title}: {:?} {tags:?}", i.official_rating);
        }
        let tags = MetaRepo::values(&store, item(&store, "Alpha, mein Film").id, "tag").unwrap();
        assert!(tags.contains(&"Oma".to_owned()), "{tags:?}");
    }
}

/// Opened again here: the provider's text may come, and the next import does not bring the old one back.
#[test]
fn a_field_opened_here_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    write(&path);
    let (store, _) = engine();
    take(&store, &path, false);
    store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE item SET locked_fields = '[]', overview = 'Vom Anbieter' WHERE title = 'Beta Film'",
                    [],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    assert_eq!(take(&store, &path, false).own, 0);
    let b = item(&store, "Beta Film");
    assert_eq!(b.overview.as_deref(), Some("Vom Anbieter"));
    assert!(b.locked_fields.is_empty());
}

/// Somebody signed in here on the same phone, so its old sign-in stayed behind. Taken off here, it stays off.
#[test]
fn a_device_taken_off_here_does_not_come_back() {
    const ALICE: &str = "11111111-1111-4111-8111-111111111111";
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = write(&path);
    let (store, _) = engine();
    let devices = |store: &Store| DeviceRepo::list_seen_since(store, 0).unwrap();
    take(&store, &path, false);
    sign_in(&c, ALICE, &"a".repeat(32), "phone");
    assert_eq!(take(&store, &path, false).devices, 1);
    // The same phone with a newer sign-in over there: it is signed in here already.
    c.execute("UPDATE Devices SET AccessToken = ?1", ["c".repeat(32)])
        .unwrap();
    assert_eq!(take(&store, &path, false).devices, 0);
    let clear = |q: &'static str| {
        store
            .db()
            .write_blocking(move |tx| {
                tx.conn().execute(q, []).unwrap();
                Ok(())
            })
            .unwrap();
    };
    clear("DELETE FROM device");
    assert_eq!(take(&store, &path, false).devices, 0);
    // An import of an earlier version noted nothing: who was signed out since, nobody knows.
    clear("DELETE FROM setting WHERE key = 'import.signins'");
    assert_eq!(take(&store, &path, false).devices, 0);
    assert!(devices(&store).is_empty());
}

#[test]
fn who_was_shut_out_there_is_not_signed_in_here() {
    const BOB: &str = "22222222-2222-4222-8222-222222222222";
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = write(&path);
    sign_in(&c, BOB, &"b".repeat(32), "bob");
    let n = c
        .execute(
            "UPDATE Permissions SET Value = 1 WHERE Kind = 2 AND UserId = ?1",
            [BOB],
        )
        .unwrap();
    assert_eq!(n, 1);
    let (store, _) = engine();
    UserRepo::create(
        &store,
        engine_domain::NewUser {
            name: "bob".into(),
            password_hash: None,
            policy: engine_domain::Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    assert_eq!(take(&store, &path, false).devices, 0);
}
