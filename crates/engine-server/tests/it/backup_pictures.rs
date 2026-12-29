//! Profile pictures travel inside the backup file and come back on every way back.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use engine_api_swiftly::BackupHost;
use engine_auth::avatar::{AvatarStore, MAX_AVATAR};
use engine_db::Store;
use engine_domain::{Id, UserRepo};
use engine_server::config::Config;
use engine_server::{cli, dbsafe};

use super::lost_disk::{config, names, person, server};

const NOW: u64 = 1_800_000_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nanna in the garden";
const JPG: &[u8] = b"\xff\xd8\xff\xe0anna at the sea";

fn id(store: &Store, name: &str) -> Id {
    UserRepo::by_name(store, name).unwrap().unwrap().id
}

fn pictures(cfg: &Config) -> AvatarStore {
    AvatarStore::new(cfg.config_dir.join("avatars"))
}

fn give(cfg: &Config, store: &Store, name: &str, bytes: &[u8]) {
    pictures(cfg).put(id(store, name), bytes).unwrap();
}

fn shown(cfg: &Config, store: &Store, name: &str) -> Option<Vec<u8>> {
    let a = pictures(cfg).get(id(store, name))?;
    Some(std::fs::read(a.path).unwrap())
}

/// How many pictures are in a database file; `None` = it has no place for them.
fn packed(file: &Path) -> Option<i64> {
    rusqlite::Connection::open(file)
        .unwrap()
        .query_row("SELECT count(*) FROM backup_picture", [], |r| r.get(0))
        .ok()
}

fn sql(file: &Path, text: &str) {
    rusqlite::Connection::open(file)
        .unwrap()
        .execute_batch(text)
        .unwrap();
}

/// A server on `<root>/old` with anna and her picture, and its backup `<root>/copy.db`.
fn old_server(root: &Path) -> std::path::PathBuf {
    let cfg = config(root, "old");
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    for name in ["anna", "ben", "carl"] {
        person(&store, name);
    }
    give(&cfg, &store, "anna", PNG);
    let file = root.join("copy.db");
    cli::backup(&cfg, &file).unwrap();
    store.db().close();
    file
}

#[test]
fn the_admin_page_brings_the_pictures_back_from_the_second_place() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("backups")).unwrap();
    let old = server(d.path(), "old");
    person(&old.store, "anna");
    give(&old.cfg, &old.store, "anna", PNG);
    old.m.run_due();
    old.store.db().close();
    std::fs::remove_dir_all(&old.cfg.config_dir).unwrap();

    let new = server(d.path(), "new");
    new.m.run_due();
    let there = new.pages.second().unwrap().only_there;
    new.pages.restore(&there[0].id).unwrap();
    new.store.db().close();
    let new = server(d.path(), "new");
    assert_eq!(shown(&new.cfg, &new.store, "anna").as_deref(), Some(PNG));

    // Going back to before the restore works the same way: a picture changed in between.
    give(&new.cfg, &new.store, "anna", JPG);
    let safety = new.pages.restore(&there[0].id).unwrap().safety_copy.id;
    new.store.db().close();
    let new = server(d.path(), "new");
    assert_eq!(shown(&new.cfg, &new.store, "anna").as_deref(), Some(PNG));
    new.pages.restore(&safety).unwrap();
    new.store.db().close();
    let new = server(d.path(), "new");
    assert_eq!(shown(&new.cfg, &new.store, "anna").as_deref(), Some(JPG));
}

#[test]
fn the_command_line_brings_the_pictures_back_and_keeps_the_replaced_one() {
    let d = tempfile::tempdir().unwrap();
    let file = old_server(d.path());
    assert_eq!(packed(&file), Some(1));

    let cfg = config(d.path(), "new");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    cli::restore(&cfg, &file).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(PNG));
    // The next backup has them too; the database in use does not carry them along.
    let next = dbsafe::backup_once(&store, &cfg, NOW).unwrap().file;
    assert_eq!(packed(&next), Some(1));
    give(&cfg, &store, "anna", JPG);
    give(&cfg, &store, "ben", JPG);
    let anna = id(&store, "anna");
    store.db().close();
    assert_eq!(packed(&cfg.db_path()), None);

    // Over a server in use: the picture of then, the one of now is kept, nobody else loses theirs.
    cli::restore(&cfg, &file).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(PNG));
    assert_eq!(shown(&cfg, &store, "ben").as_deref(), Some(JPG));
    let kept = cfg.config_dir.join("avatars.before-restore");
    assert_eq!(
        std::fs::read(kept.join(format!("{anna}.jpg"))).unwrap(),
        JPG
    );
}

#[test]
fn a_backup_without_pictures_restores_and_touches_none() {
    let d = tempfile::tempdir().unwrap();
    let file = old_server(d.path());
    // As every version before this one made it.
    sql(&file, "DROP TABLE IF EXISTS backup_picture; VACUUM;");
    let cfg = config(d.path(), "old");
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    give(&cfg, &store, "anna", JPG);
    store.db().close();
    cli::restore(&cfg, &file).unwrap();
    let mut notes = Vec::new();
    let store = dbsafe::open_with_restore(&cfg, &mut notes).unwrap();
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(JPG));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].id, "database_restored_by_admin");
}

/// The file may come from anywhere: only real pictures of people in it get in, under our own names.
#[test]
fn a_forged_package_writes_nothing_but_pictures_of_its_people() {
    let d = tempfile::tempdir().unwrap();
    let file = old_server(d.path());
    let png: String = PNG.iter().map(|b| format!("{b:02x}")).collect();
    sql(
        &file,
        &format!(
            "DROP TABLE backup_picture; CREATE TABLE backup_picture(user_id, bytes);
             INSERT INTO backup_picture SELECT id, x'{png}' FROM user WHERE name = 'anna';
             INSERT INTO backup_picture SELECT id, 'GIF89a' FROM user WHERE name = 'anna';
             INSERT INTO backup_picture SELECT id, CAST('GIF89a' AS BLOB) FROM user WHERE name = 'ben';
             INSERT INTO backup_picture SELECT id, x'89504e470d0a1a0a' || zeroblob({MAX_AVATAR}) FROM user WHERE name = 'carl';
             INSERT INTO backup_picture SELECT id, CAST(x'89504e470d0a1a0a' || zeroblob({MAX_AVATAR}) AS BLOB) FROM user WHERE name = 'carl';
             INSERT INTO backup_picture VALUES ('../../evil', x'{png}'), (x'2e2e2f6576696c', x'{png}'),
                 (NULL, x'{png}'), (x'000102030405060708090a0b0c0d0e0f', x'{png}');"
        ),
    );
    let cfg = config(d.path(), "new");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    cli::restore(&cfg, &file).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    let anna = id(&store, "anna");
    assert_eq!(names(pictures(&cfg).dir()), [format!("{anna}.png")]);
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(PNG));
    assert_eq!(names(d.path()), ["copy.db", "new", "old"]);
}

#[cfg(unix)]
#[test]
fn links_are_followed_neither_into_a_backup_nor_out_of_one() {
    use std::os::unix::fs::symlink;
    let d = tempfile::tempdir().unwrap();
    let file = old_server(d.path());
    let outside = d.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let foreign = outside.join("foreign.png");
    std::fs::write(&foreign, PNG).unwrap();

    // The folder is a link: nothing goes through it, the admin hears of it, the next start tries again.
    let cfg = config(d.path(), "new");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    let folder = cfg.config_dir.join("avatars");
    symlink(&outside, &folder).unwrap();
    cli::restore(&cfg, &file).unwrap();
    let mut notes = Vec::new();
    let store = dbsafe::open_with_restore(&cfg, &mut notes).unwrap();
    assert!(notes.iter().any(|p| p.id == "pictures_not_restored"));
    assert_eq!(names(&outside), ["foreign.png"]);
    let (anna, ben) = (id(&store, "anna"), id(&store, "ben"));
    store.db().close();
    std::fs::remove_file(&folder).unwrap();

    // A link under the name of the half-written file is replaced, not written through.
    std::fs::create_dir(&folder).unwrap();
    symlink(&foreign, folder.join(format!(".{anna}.tmp"))).unwrap();
    let mut notes = Vec::new();
    let store = dbsafe::open_with_restore(&cfg, &mut notes).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(PNG));
    assert_eq!(names(&folder), [format!("{anna}.png")]);

    // A link in place of a picture stays out of the backup.
    symlink(&foreign, folder.join(format!("{ben}.png"))).unwrap();
    let made = dbsafe::backup_once(&store, &cfg, NOW).unwrap().file;
    assert_eq!(packed(&made), Some(1));
}

/// A damaged database is replaced by itself; the pictures on the disk are newer than the backup.
#[test]
fn the_self_repair_fills_gaps_and_replaces_no_picture() {
    let d = tempfile::tempdir().unwrap();
    let cfg = config(d.path(), "config");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    person(&store, "anna");
    person(&store, "ben");
    give(&cfg, &store, "anna", PNG);
    give(&cfg, &store, "ben", PNG);
    dbsafe::backup_once(&store, &cfg, NOW).unwrap();
    give(&cfg, &store, "anna", JPG);
    pictures(&cfg).delete(id(&store, "ben"));
    store.db().close();
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", cfg.db_path().display()));
    }
    std::fs::write(cfg.db_path(), vec![0xABu8; 8192]).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert_eq!(shown(&cfg, &store, "anna").as_deref(), Some(JPG));
    assert_eq!(shown(&cfg, &store, "ben").as_deref(), Some(PNG));
    store.db().close();
    assert_eq!(packed(&cfg.db_path()), None);
}

/// The copy for an update goes back to the version before, on the same disk: the pictures are there.
#[test]
fn the_copy_for_an_update_has_no_pictures() {
    let d = tempfile::tempdir().unwrap();
    let s = server(d.path(), "config");
    person(&s.store, "anna");
    give(&s.cfg, &s.store, "anna", PNG);
    let copy = dbsafe::backup_pre_update(&s.store, &s.cfg, NOW, "9.9.9").unwrap();
    assert_eq!(packed(&copy.file), None);
}
