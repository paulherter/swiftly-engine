//! A new top folder under the media dir becomes a library while the server runs (A5), by the
//! same rules as boot. The check runs by hand (`check_new_libraries`), no timers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use engine_domain::{Library, LibraryKind, LibraryRepo};
use engine_server::{App, Config, boot_with_key};

use super::arr1::no_watch_scanner;

fn touch(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"x").unwrap();
}

async fn app(libraries: Option<&str>) -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Movies/Alpha (2020)/Alpha (2020).mkv"));
    let app = boot_in(&tmp, libraries).await;
    (tmp, app)
}

/// Boots on a prepared temp dir (`media/` as it is, config in `config/`, cache in `cache/`).
async fn boot_in(tmp: &tempfile::TempDir, libraries: Option<&str>) -> App {
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        libraries: libraries.map(|l| l.replace("{media}", &r.join("media").display().to_string())),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, no_watch_scanner(), None);
    // The boot scan must be over before the test changes libraries.
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        tokio::task::yield_now().await;
    }
    app
}

fn libs(app: &App) -> Vec<Library> {
    LibraryRepo::list(app.store().unwrap()).unwrap()
}

fn add_shows(tmp: &tempfile::TempDir) {
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Shows/Title/Season 01/Title S01E01.mkv"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_top_folder_becomes_a_scanned_library_without_restart() {
    let (tmp, app) = app(None).await;
    assert_eq!(libs(&app).len(), 1);
    assert_eq!(app.check_new_libraries(), 0, "nothing new yet");
    add_shows(&tmp);
    assert_eq!(app.check_new_libraries(), 1);
    let all = libs(&app);
    assert_eq!(all.len(), 2);
    let shows = all.iter().find(|l| l.name == "Shows").unwrap();
    assert_eq!(shows.kind, LibraryKind::Shows);
    assert!(shows.last_scan_at.is_some(), "the new library was scanned");
    assert_eq!(app.check_new_libraries(), 0, "a second check adds nothing");
    assert_eq!(libs(&app).len(), 2);
}

/// Swiftly is films, series, Live TV and music: a folder of books or audiobooks, known by its name or by what
/// is inside, becomes no library, neither at boot nor while running. Named in `SWIFTLY_LIBRARIES` it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_books_does_not_become_a_library_by_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Movies/Alpha (2020)/Alpha (2020).mkv"));
    touch(&r.join("media/Audiobooks/Author/Title/01.mp3"));
    touch(&r.join("media/Lesestoff/Author/Title.epub"));
    let names = |app: &App| -> Vec<String> { libs(app).into_iter().map(|l| l.name).collect() };
    let app = boot_in(&tmp, None).await;
    assert_eq!(names(&app), ["Movies"], "not at boot");
    assert_eq!(app.check_new_libraries(), 0);
    touch(&r.join("media/Books/Author/Title/Title.m4b"));
    touch(&r.join("media/Regal/Author/Title.epub"));
    assert_eq!(app.check_new_libraries(), 0, "not while running");
    assert_eq!(names(&app), ["Movies"]);
    assert!(
        r.join("media/Regal/Author/Title.epub").is_file(),
        "the files stay"
    );
    drop(app);

    let app = boot_in(&tmp, Some("Regal={media}/Regal:books")).await;
    let regal = libs(&app).into_iter().find(|l| l.name == "Regal").unwrap();
    assert_eq!(regal.kind, LibraryKind::Books);
}

/// "Book" in the name of a folder of films does not hide it, at boot or while running.
#[tokio::test(flavor = "multi_thread")]
async fn a_film_folder_with_book_in_its_name_becomes_a_library() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Comic Book Movies/Alpha (2020)/Alpha (2020).mkv"));
    let app = boot_in(&tmp, None).await;
    let kinds = |app: &App| -> Vec<(String, LibraryKind)> {
        libs(app).into_iter().map(|l| (l.name, l.kind)).collect()
    };
    let comics = ("Comic Book Movies".to_owned(), LibraryKind::Movies);
    assert_eq!(kinds(&app), std::slice::from_ref(&comics));

    // Empty it waits like any other folder; the films decide.
    std::fs::create_dir_all(r.join("media/Buchverfilmungen")).unwrap();
    assert_eq!(app.check_new_libraries(), 0);
    touch(&r.join("media/Buchverfilmungen/Beta (2021)/Beta (2021).mkv"));
    assert_eq!(app.check_new_libraries(), 1);
    let films = ("Buchverfilmungen".to_owned(), LibraryKind::Movies);
    let all = kinds(&app);
    assert_eq!(all.len(), 2);
    assert!(all.contains(&comics) && all.contains(&films), "{all:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_new_folder_waits_for_its_first_file_before_it_gets_a_type() {
    let (tmp, app) = app(None).await;
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir_all(r.join("media/Sammlung")).unwrap();
    assert_eq!(
        app.check_new_libraries(),
        0,
        "an empty folder is not typed yet"
    );
    assert_eq!(libs(&app).len(), 1);
    touch(&r.join("media/Sammlung/Artist/Album/01 Song.mp3"));
    assert_eq!(app.check_new_libraries(), 1);
    let lib = libs(&app)
        .into_iter()
        .find(|l| l.name == "Sammlung")
        .unwrap();
    assert_eq!(
        lib.kind,
        LibraryKind::Music,
        "typed by its content, not the movies fallback"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_library_stays_removed_while_running() {
    let (tmp, app) = app(None).await;
    add_shows(&tmp);
    assert_eq!(app.check_new_libraries(), 1);
    let movies = libs(&app).into_iter().find(|l| l.name == "Movies").unwrap();
    let shows = libs(&app).into_iter().find(|l| l.name == "Shows").unwrap();
    LibraryRepo::delete(app.store().unwrap(), movies.id).unwrap();
    LibraryRepo::delete(app.store().unwrap(), shows.id).unwrap();
    assert_eq!(app.check_new_libraries(), 0);
    assert!(libs(&app).is_empty(), "removed libraries do not come back");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_override_env_adds_nothing() {
    let (tmp, app) = app(Some("Movies={media}/Movies")).await;
    assert_eq!(libs(&app).len(), 1);
    add_shows(&tmp);
    assert_eq!(app.check_new_libraries(), 0);
    assert_eq!(libs(&app).len(), 1);
}

/// A5 review 2, finding 3: a folder that `apply_libraries` refused must not be remembered as
/// handled; the next check tries it again (a restart would add it too). The refusal here is a
/// cache folder that lies inside the new folder for one check (`check_root`).
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_folder_is_tried_again_at_the_next_check() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Movies/Alpha (2020)/Alpha (2020).mkv"));
    std::fs::create_dir_all(r.join("realcache")).unwrap();
    std::os::unix::fs::symlink(r.join("realcache"), r.join("cache")).unwrap();
    let app = boot_in(&tmp, None).await;
    assert_eq!(libs(&app).len(), 1);

    add_shows(&tmp);
    std::fs::create_dir_all(r.join("media/Shows/cachetmp")).unwrap();
    std::fs::remove_file(r.join("cache")).unwrap();
    std::os::unix::fs::symlink(r.join("media/Shows/cachetmp"), r.join("cache")).unwrap();
    assert_eq!(
        app.check_new_libraries(),
        0,
        "a folder that holds the cache is refused"
    );
    assert_eq!(libs(&app).len(), 1);

    std::fs::remove_file(r.join("cache")).unwrap();
    std::os::unix::fs::symlink(r.join("realcache"), r.join("cache")).unwrap();
    assert_eq!(
        app.check_new_libraries(),
        1,
        "once the reason is gone the folder becomes a library without a restart"
    );
    assert!(libs(&app).iter().any(|l| l.name == "Shows"));
}

/// A5 review 2, finding 4 (open, kept as documented behaviour): boot made one "Media" library
/// for loose files at the top of the media dir (root = media dir). A folder created later lies
/// inside that library and is not added while running; a restart would add it as a second,
/// overlapping library. Which of the two is right is a product decision.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_under_a_loose_files_media_library_is_not_added_while_running_open_a5_4() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Alpha (2020).mkv"));
    let app = boot_in(&tmp, None).await;
    let all = libs(&app);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "Media");
    assert_eq!(all[0].roots, vec![r.join("media")]);

    add_shows(&tmp);
    assert_eq!(app.check_new_libraries(), 0, "part of the Media library");
    assert_eq!(libs(&app).len(), 1);
}

/// Taken over from an old server: `/media/x/films` is a library, so neither the running server nor
/// a restart puts one for the whole of `/media/x` on top.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_around_an_existing_library_gets_none_of_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/x/films/Alpha (2020)/Alpha (2020).mkv"));
    let app = boot_in(&tmp, None).await;
    let store = app.store().unwrap();
    LibraryRepo::delete(store, libs(&app)[0].id).unwrap();
    LibraryRepo::create(
        store,
        engine_domain::NewLibrary {
            name: "Filme".into(),
            kind: LibraryKind::Movies,
            roots: vec![r.join("media/x/films")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    assert_eq!(app.check_new_libraries(), 0);
    drop(app);
    let app = boot_in(&tmp, None).await;
    assert_eq!(app.check_new_libraries(), 0);
    let names: Vec<String> = libs(&app).into_iter().map(|l| l.name).collect();
    assert_eq!(names, ["Filme"]);
}

/// The first-run import left the folder out: the old server did not show it. A restart must not
/// bring it back as a surprise; making a library from it by hand works as ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_left_out_by_the_import_stays_out() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    touch(&r.join("media/Movies/Alpha (2020)/Alpha (2020).mkv"));
    add_shows(&tmp);
    let app = boot_in(&tmp, None).await;
    let store = app.store().unwrap();
    let shows = libs(&app).into_iter().find(|l| l.name == "Shows").unwrap();
    LibraryRepo::delete(store, shows.id).unwrap();
    engine_domain::SettingRepo::set(
        store,
        "import.left_out_folders",
        serde_json::json!([r.join("media/Shows")]),
        1,
    )
    .unwrap();
    drop(app);
    let app = boot_in(&tmp, None).await;
    assert_eq!(app.check_new_libraries(), 0);
    let names: Vec<String> = libs(&app).into_iter().map(|l| l.name).collect();
    assert_eq!(names, ["Movies"]);
}

/// "Movies" said the type of this folder. Under another name the type stays, whatever lies inside, and no second library
/// is made for the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_library_is_the_same_one_after_a_restart() {
    let (tmp, first) = app(None).await;
    let was = libs(&first).remove(0);
    LibraryRepo::rename(first.store().unwrap(), was.id, "Abend").unwrap();
    drop(first);
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    for n in 1..6 {
        touch(&r.join(format!("media/Movies/Title/Season 01/Title S01E0{n}.mkv")));
    }
    let again = boot_in(&tmp, None).await;
    assert_eq!(again.check_new_libraries(), 0);
    let all = libs(&again);
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].id, all[0].name.as_str(), all[0].kind),
        (was.id, "Abend", LibraryKind::Movies)
    );
}
