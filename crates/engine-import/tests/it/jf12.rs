#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Jellyfin 10.11.0 and 12.4.0 databases, made by real containers with the same seeded content
//! (`tests/fixtures/jellyfin-*.sql`, fake titles and users): both give one identical import report,
//! a second run changes nothing, and a layout the reader does not know gives a readable error.
use std::path::{Path, PathBuf};

use crate::common::*;
use engine_db::Store;
use engine_domain::{
    ItemKind, ItemRepo, Library, LibraryKind, LibraryRepo, NewLibrary, Numbers, ParentRef, UserRepo,
};
use engine_import::{Options, run};
use rusqlite::Connection;

pub fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

pub fn fixture(dir: &Path, name: &str) -> PathBuf {
    let sql = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap();
    let path = dir.join("jellyfin.db");
    let c = Connection::open(&path).unwrap();
    // The dump lists tables alphabetically, rows may come before the table they point to.
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(&sql).unwrap();
    path
}

/// An engine with the seeded titles: Alpha (file path), Beta (file path), the series with a season
/// and two episodes (by structure).
pub fn engine() -> (Store, Library) {
    let store = Store::new();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Media".into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from("/data")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mut alpha = up(
        &lib,
        ItemKind::Movie,
        "Alpha Film",
        Some(2020),
        "fp:1:aa",
        None,
    );
    alpha.files = vec![file(
        &lib,
        "Movies/Alpha Film (2020)",
        "Alpha Film (2020).mkv",
        9_000_000,
    )];
    let mut beta = up(
        &lib,
        ItemKind::Movie,
        "Beta Film",
        Some(2021),
        "fp:1:bb",
        None,
    );
    beta.files = vec![file(
        &lib,
        "Movies/Beta Film (2021)",
        "Beta Film (2021).mkv",
        9_000_000,
    )];
    let series = up(
        &lib,
        ItemKind::Series,
        "Gamma Show",
        Some(2019),
        "name:series:gammashow:2019",
        None,
    );
    let mut season = up(
        &lib,
        ItemKind::Season,
        "Season 1",
        None,
        "name:series:gammashow:2019:S1",
        Some(ParentRef::InBatch(2)),
    );
    season.numbers = Some(Numbers {
        season: Some(1),
        ..Numbers::default()
    });
    let mut batch = vec![alpha, beta, series, season];
    for n in 1..=2 {
        let mut ep = up(
            &lib,
            ItemKind::Episode,
            &format!("Gamma {n}"),
            None,
            &format!("name:series:gammashow:2019:S1E{n}"),
            Some(ParentRef::InBatch(3)),
        );
        ep.numbers = Some(Numbers {
            season: Some(1),
            episode: Some(n),
            ..Numbers::default()
        });
        ep.files = vec![file(
            &lib,
            "Shows/Gamma Show (2019)/Season 01",
            &format!("Gamma Show S01E0{n}.mkv"),
            9_000_000,
        )];
        batch.push(ep);
    }
    ItemRepo::upsert_batch(&store, batch).unwrap();
    (store, lib)
}

/// What a person sees afterwards, by title: watch state per user and box set members.
fn state(s: &Store) -> String {
    s.db()
        .read_blocking(|c| {
            let mut out = String::new();
            for q in [
                "SELECT u.name, i.title, d.played, d.play_count, d.position_ms, d.is_favorite, COALESCE(d.last_played_at,-1) \
                 FROM user_item_data d JOIN user u ON u.id = d.user_id JOIN item i ON i.content_key = d.content_key ORDER BY 1,2",
                "SELECT k.title, m.title FROM collection_item ci JOIN item k ON k.id = ci.collection_id \
                 JOIN item m ON m.id = ci.item_id ORDER BY 1, ci.ord",
                "SELECT name FROM user ORDER BY 1",
            ] {
                let mut st = c.prepare(q).unwrap();
                let n = st.column_count();
                let rows = st
                    .query_map([], |r| {
                        Ok((0..n)
                            .map(|i| match r.get_ref(i).unwrap() {
                                rusqlite::types::ValueRef::Text(t) => {
                                    String::from_utf8_lossy(t).into_owned()
                                }
                                v => format!("{v:?}"),
                            })
                            .collect::<Vec<_>>()
                            .join("|"))
                    })
                    .unwrap();
                for r in rows {
                    out.push_str(&r.unwrap());
                    out.push('\n');
                }
                out.push_str("--\n");
            }
            Ok(out)
        })
        .unwrap()
}

struct Outcome {
    dry: String,
    first: String,
    second: String,
    state: String,
}

fn import(name: &str) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path(), name);
    let (store, _lib) = engine();
    let json = |r| serde_json::to_string_pretty(&r).unwrap();
    let dry = run(&store, &db, &opts(true)).unwrap();
    assert!(
        state(&store).contains("--\n--\n"),
        "a dry run writes nothing"
    );
    let first = run(&store, &db, &opts(false)).unwrap();
    let second = run(&store, &db, &opts(false)).unwrap();
    assert!(second.is_noop(), "{name}: a second run changes something");
    assert_eq!(second.users.created, 0);
    assert_eq!(second.data.created + second.data.updated, 0);
    assert_eq!(second.collections.members_added, 0);
    assert_eq!(second.users.aliases_added, 0);
    Outcome {
        dry: json(dry),
        first: json(first),
        second: json(second),
        state: state(&store),
    }
}

#[test]
fn the_12_4_and_the_10_11_database_give_the_same_report() {
    let old = import("jellyfin-10.11.sql");
    let new = import("jellyfin-12.4.sql");
    assert_eq!(old.dry, new.dry, "dry-run report differs");
    assert_eq!(old.first, new.first, "first report differs");
    assert_eq!(old.second, new.second, "second report differs");
    assert_eq!(old.state, new.state, "imported state differs");
}

#[test]
fn the_seeded_content_arrives_in_the_engine() {
    for name in ["jellyfin-10.11.sql", "jellyfin-12.4.sql"] {
        let o = import(name);
        let first: serde_json::Value = serde_json::from_str(&o.first).unwrap();
        assert_eq!(first["users"]["created"], 2, "{name}");
        assert_eq!(first["users"]["aliases_added"], 2, "{name}");
        assert_eq!(first["items"]["movie"]["unmatched"], 0, "{name}");
        assert_eq!(first["items"]["episode"]["unmatched"], 0, "{name}");
        assert_eq!(first["collections"]["created"], 1, "{name}");
        assert_eq!(first["collections"]["members_added"], 2, "{name}");
        assert!(first["data"]["created"].as_i64().unwrap() >= 5, "{name}");
        assert!(
            o.state.contains("Test Box") && o.state.contains("Alpha Film"),
            "{name}: {}",
            o.state
        );
    }
}

#[test]
fn the_user_ids_of_jellyfin_stay_as_aliases() {
    for name in ["jellyfin-10.11.sql", "jellyfin-12.4.sql"] {
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path(), name);
        let (store, _lib) = engine();
        run(&store, &db, &opts(false)).unwrap();
        let old = engine_domain::Id::from_hex("11111111-1111-4111-8111-111111111111").unwrap();
        let alice = UserRepo::by_alias(&store, old).unwrap();
        assert!(alice.is_some(), "{name}: the old user id is no alias");
    }
}

#[test]
fn the_source_database_is_not_written_and_no_password_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path(), "jellyfin-12.4.sql");
    let before = std::fs::read(&db).unwrap();
    let (store, _lib) = engine();
    let report = run(&store, &db, &opts(false)).unwrap();
    assert_eq!(
        before,
        std::fs::read(&db).unwrap(),
        "the source file changed"
    );
    let text = serde_json::to_string(&report).unwrap();
    assert!(!text.contains("PBKDF2"), "a password hash is in the report");
    assert!(!dir.path().join("jellyfin.db-wal").exists());
}

fn broken(dir: &Path, sql: &str) -> PathBuf {
    let path = dir.join("jellyfin.db");
    Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    path
}

fn failure(sql: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let db = broken(dir.path(), sql);
    let (store, _lib) = engine();
    let e = run(&store, &db, &opts(true)).expect_err("an unknown layout must be refused");
    let text = e.to_string();
    assert!(!text.is_empty());
    text
}

#[test]
fn an_unknown_layout_gives_a_readable_error() {
    // 10.10 and older: no Users table in jellyfin.db.
    let t = failure("CREATE TABLE TypedBaseItems (guid BLOB);");
    assert!(t.contains("Users") && t.contains("10.10"), "{t}");
    // A newer version that renamed a column the reader needs.
    let t = failure(
        "CREATE TABLE Users (Id TEXT, Name TEXT, Password TEXT, MaxParentalRatingScore INTEGER, InternalId INTEGER);
         CREATE TABLE BaseItems (Id TEXT, Type TEXT);
         CREATE TABLE UserData (ItemId TEXT);",
    );
    assert!(t.contains("Username") && t.contains("not known"), "{t}");
    // Not a database at all.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jellyfin.db");
    std::fs::write(
        &path,
        b"this is not sqlite, just some text that is long enough to look like a file",
    )
    .unwrap();
    let (store, _lib) = engine();
    let e = run(&store, &path, &opts(true)).expect_err("text is no database");
    assert!(!e.to_string().is_empty());
}

/// A playlist row made from the box set row of the fixture (it has every NOT NULL column), with the given `Data`.
fn add_playlist(db: &Path, data_json: &str, links: &[(&str, i64)]) {
    let c = Connection::open(db).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(
        "CREATE TEMP TABLE pl AS SELECT * FROM BaseItems WHERE Type LIKE '%Movies.BoxSet' LIMIT 1;
         UPDATE pl SET Id = 'AAAAAAAA-0000-4000-8000-00000000000A', Type = 'MediaBrowser.Controller.Playlists.Playlist', Name = 'Evening', Path = '%AppDataPath%/playlists/Evening';",
    )
    .unwrap();
    c.execute("UPDATE pl SET Data = ?1", [data_json]).unwrap();
    c.execute_batch("INSERT INTO BaseItems SELECT * FROM pl;")
        .unwrap();
    for (child, order) in links {
        c.execute(
            "INSERT INTO LinkedChildren (ParentId, SortOrder, ChildId, ChildType) VALUES ('AAAAAAAA-0000-4000-8000-00000000000A', ?1, (SELECT Id FROM BaseItems WHERE Name LIKE ?2 LIMIT 1), 0)",
            rusqlite::params![order, child],
        )
        .unwrap();
    }
}

fn names(db: &engine_import::SrcDb, ids: &[engine_domain::Id]) -> Vec<String> {
    ids.iter()
        .map(|i| {
            db.items
                .iter()
                .find(|x| x.id == *i)
                .map_or("?".to_owned(), |x| x.name.clone())
        })
        .collect()
}

#[test]
fn a_12_x_playlist_keeps_the_order_of_its_linked_children() {
    use engine_import::{JellyfinReader, SourceReader};
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path(), "jellyfin-12.4.sql");
    // Inserted Alpha first, but SortOrder says Beta, then Alpha.
    add_playlist(
        &db,
        r#"{"OwnerUserId":"22222222222242228222222222222222","PlaylistMediaType":"Video"}"#,
        &[("Alpha Film", 1), ("Beta Film", 0)],
    );
    let src = JellyfinReader::new(&db).read().unwrap();
    assert_eq!(src.playlists.len(), 1);
    let p = &src.playlists[0];
    assert_eq!(p.name, "Evening");
    assert_eq!(
        p.owner,
        Some(engine_domain::Id::from_hex("22222222-2222-4222-8222-222222222222").unwrap())
    );
    assert!(!p.audio);
    assert_eq!(names(&src, &p.members), ["Beta Film", "Alpha Film"]);
}

#[test]
fn a_10_11_playlist_lists_its_members_inside_its_data_json() {
    use engine_import::{JellyfinReader, SourceReader};
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path(), "jellyfin-10.11.sql");
    let c = Connection::open(&db).unwrap();
    let (alpha, beta_path): (String, String) = (
        c.query_row(
            "SELECT Id FROM BaseItems WHERE Name LIKE 'Alpha Film' AND Type LIKE '%Movie'",
            [],
            |r| r.get(0),
        )
        .unwrap(),
        c.query_row(
            "SELECT Path FROM BaseItems WHERE Name LIKE 'Beta Film' AND Type LIKE '%Movie'",
            [],
            |r| r.get(0),
        )
        .unwrap(),
    );
    drop(c);
    // The shape Jellyfin 10.11.0 wrote for a real playlist: `ItemId` as 32 hex digits, `Path` for the other.
    let json = format!(
        r#"{{"OwnerUserId":"11111111111141118111111111111111","OpenAccess":true,"PlaylistMediaType":"Video","LinkedChildren":[{{"Path":"{beta_path}","Type":"Manual"}},{{"Path":"/gone/File.mkv","Type":"Manual","ItemId":"{}"}},{{"Type":"Manual","ItemId":"{}"}}]}}"#,
        "f".repeat(32),
        alpha.replace('-', "").to_lowercase()
    );
    add_playlist(&db, &json, &[]);
    let src = JellyfinReader::new(&db).read().unwrap();
    assert_eq!(src.playlists.len(), 1);
    let p = &src.playlists[0];
    // Path entry first, then an id nobody has (kept: the report counts it), then the id entry.
    assert_eq!(names(&src, &p.members), ["Beta Film", "?", "Alpha Film"]);
    assert_eq!(p.members.len(), 3);
}
