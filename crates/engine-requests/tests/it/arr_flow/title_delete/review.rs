//! What a fresh reader of the code found. Every case was red before its correction.

use super::*;

pub(super) fn deleted(r: &Rig) -> Vec<String> {
    let all = r.changes().into_iter();
    all.filter(|c| c.starts_with("DELETE")).collect()
}

/// The entry of the film with this service is watched, and there is nothing in it.
fn watches_film(w: &Shared) {
    let mut w = w.lock().unwrap();
    let row =
        json!({"tmdbId": 603, "title": "Film", "monitored": true, "path": "/media/Film (1999)"});
    w.add("movie", row);
}

fn film_watched(w: &Shared) -> bool {
    w.lock().unwrap().movies[&1]["monitored"] == true
}

// ---- 1: a service that watches the title without a file of it ----

#[tokio::test]
async fn a_second_service_that_only_watches_the_film_stops_too() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let four = uhd(&r, ArrKind::Radarr);
    watches_film(&four);
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
    assert!(!film_watched(&r.world));
    assert!(
        !film_watched(&four),
        "it would load the film again: {done:?}"
    );
}

#[tokio::test]
async fn only_the_version_with_the_file_goes_and_the_other_is_still_named() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let four = uhd(&r, ArrKind::Radarr);
    watches_film(&four);
    let p = look(&r, film).await;
    let l: Vec<_> = p
        .parts
        .iter()
        .map(|x| (x.quality, x.files, x.possible))
        .collect();
    assert_eq!(l, [("hd", 1, true), ("4k", 0, true)]);
    let done = delete(&r, film, |x| x.quality == "hd").await.unwrap();
    assert!(
        done.done && !there(&path) && done.parts.len() == 1,
        "{done:?}"
    );
    assert!(film_watched(&four), "nobody chose it");
}

#[tokio::test]
async fn not_done_while_the_second_service_may_still_be_looking() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let four = uhd(&r, ArrKind::Radarr);
    watches_film(&four);
    four.lock().unwrap().broken = Some(("PUT /movie/1", 500));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!there(&path));
    assert!(!done.done, "{done:?}");
    let l: Vec<_> = done.parts.iter().map(|x| (x.quality, x.why.code)).collect();
    let open = Some(DeleteCode::StillWatched);
    assert_eq!(l, [("hd", None), ("4k", open)]);
}

/// Somebody took the file away in the folder, and Radarr noticed: it looks for the film again, while the library still shows it.
#[tokio::test]
async fn a_film_whose_file_was_taken_away_by_hand_is_not_looked_for_afterwards() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    std::fs::remove_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    r.world.lock().unwrap().files.clear();
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    assert!(!film_watched(&r.world));
}

// ---- 2: the same end of the path in another place ----

/// Radarr has its film under `at`, the library one of the same name and size under its own folder.
fn elsewhere(r: &Rig, at: &str) -> (Disk, Id, String) {
    let (d, film, path) = plain_film(r);
    let mut w = r.world.lock().unwrap();
    w.files[0]["path"] = json!(format!("{at}/Film (1999)/Film.mkv"));
    w.movies.get_mut(&1).unwrap()["path"] = json!(format!("{at}/Film (1999)"));
    w.on_delete = Some(Box::new(|_| {}));
    drop(w);
    (d, film, path)
}

async fn left_alone(r: &Rig, film: Id, path: &str) {
    let p = look(r, film).await;
    let done = delete(r, film, |_| true).await;
    assert_eq!(deleted(r), Vec::<String>::new(), "{p:?}");
    assert!(!p.possible && done.is_err(), "{p:?}");
    assert!(there(path) && film_watched(&r.world));
}

#[tokio::test]
async fn another_copy_the_server_can_see_itself_stays() {
    let r = rig();
    let old = std::env::temp_dir().join(format!("swiftly-old-{}", uid()));
    std::fs::create_dir_all(old.join("Film (1999)")).unwrap();
    std::fs::write(old.join("Film (1999)/Film.mkv"), "x".repeat(1920)).unwrap();
    let (_d, film, path) = elsewhere(&r, old.to_str().unwrap());
    r.world.lock().unwrap().root_folders = Some(vec![old.to_str().unwrap().into()]);
    left_alone(&r, film, &path).await;
    std::fs::remove_dir_all(&old).unwrap();
}

#[tokio::test]
async fn a_copy_under_another_folder_of_the_service_stays() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/old");
    let new = d.root.to_str().unwrap().to_owned();
    r.world.lock().unwrap().root_folders = Some(vec!["/old".into(), new]);
    left_alone(&r, film, &path).await;
}

#[tokio::test]
async fn a_folder_that_lacks_the_other_titles_of_the_service_is_not_its_folder() {
    let r = rig();
    let (_d, film, path) = elsewhere(&r, "/old");
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/old".into()]);
        for (n, id) in [("A (2001)", 11), ("B (2002)", 12), ("C (2003)", 13)] {
            let row = json!({"tmdbId": id, "monitored": true, "hasFile": true, "path": format!("/old/{n}")});
            w.add("movie", row);
        }
    }
    left_alone(&r, film, &path).await;
}

#[tokio::test]
async fn a_copy_written_at_another_time_stays() {
    let r = rig();
    let old = std::env::temp_dir().join(format!("swiftly-old-{}", uid()));
    std::fs::create_dir_all(old.join("Film (1999)")).unwrap();
    let copy = old.join("Film (1999)/Film.mkv");
    std::fs::write(&copy, "x".repeat(1920)).unwrap();
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(90_000);
    let f = std::fs::File::options().write(true).open(&copy).unwrap();
    f.set_modified(then).unwrap();
    let (_d, film, path) = elsewhere(&r, "/old");
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/old".into()]);
        w.mount = Some(("/old".into(), old.to_str().unwrap().into()));
    }
    left_alone(&r, film, &path).await;
    std::fs::remove_dir_all(&old).unwrap();
}

/// The usual way to run both in containers: `/movies` there is `/media/movies` here.
#[tokio::test]
async fn the_usual_two_containers_still_work() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/movies");
    let root = d.root.to_str().unwrap().to_owned();
    for n in ["A (2001)", "B (2002)", "C (2003)"] {
        std::fs::create_dir_all(d.root.join(n)).unwrap();
    }
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/movies".into(), "/kids".into()]);
        w.mount = Some(("/movies".into(), root.clone()));
        for (n, id) in [("A (2001)", 11), ("B (2002)", 12), ("C (2003)", 13)] {
            let row = json!({"tmdbId": id, "monitored": true, "hasFile": true, "path": format!("/movies/{n}")});
            w.add("movie", row);
        }
        w.on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p.replacen("/movies", &root, 1)).unwrap();
        }));
    }
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
}

/// Free and total bytes of the disk this folder really lies on.
fn space_of(dir: &Path) -> (u64, u64) {
    let s = rustix::fs::statvfs(dir).unwrap();
    (s.f_bavail * s.f_frsize, s.f_blocks * s.f_frsize)
}

/// A NAS at home: one folder of the NAS, `/data/media/Filme` for Radarr and another path here, and Radarr says how big the disk is.
#[tokio::test]
async fn one_folder_of_a_nas_under_two_container_paths_can_be_deleted() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/data/media/Filme");
    let root = d.root.to_str().unwrap().to_owned();
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/data/media/Filme".into()]);
        w.mount = Some(("/data/media/Filme".into(), root.clone()));
        w.space = Some(space_of(&d.root));
        w.on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p.replacen("/data/media/Filme", &root, 1)).unwrap();
        }));
    }
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
}

/// A mirror on a second disk, complete and with the times kept: only the size of the disk tells it apart.
#[tokio::test]
async fn a_complete_mirror_on_another_disk_stays_and_the_window_says_so() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/movies");
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/movies".into()]);
        w.mount = Some(("/movies".into(), d.root.to_str().unwrap().into()));
        let (free, total) = space_of(&d.root);
        w.space = Some((free, total * 2));
    }
    left_alone(&r, film, &path).await;
    let p = look(&r, film).await;
    assert_eq!(p.why.code, Some(DeleteCode::FilePlaceUnclear));
    // With both folders: the one of the service and the one of the server.
    let values = p.why.values.unwrap();
    let here = Path::new(&path).parent().unwrap().to_str().unwrap();
    assert_eq!(values["there"], "/movies/Film (1999)");
    assert_eq!(values["here"], here);
}

/// Two containers can call two disks by the same name.
#[tokio::test]
async fn the_same_path_on_another_disk_stays() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let (free, total) = space_of(&d.root);
    r.world.lock().unwrap().space = Some((free, total * 2));
    left_alone(&r, film, &path).await;
    // The same disk after all.
    r.world.lock().unwrap().space = Some((free, total));
    assert!(delete(&r, film, |_| true).await.unwrap().done);
    assert!(!there(&path));
}

// ---- whether "Löschen" is shown at all ----

async fn offered(r: &Rig, item: Id) -> bool {
    r.svc
        .delete_offered(&r.admin, item, &no_limits())
        .await
        .unwrap()
}

#[tokio::test]
async fn deleting_is_offered_only_where_a_service_has_the_title() {
    let r = rig();
    let (_d, film, _path) = plain_film(&r);
    assert!(offered(&r, film).await);
    // Radarr does not have it.
    let entry = r.world.lock().unwrap().movies.remove(&1).unwrap();
    assert!(!offered(&r, film).await);
    // A second one has it.
    let four = uhd(&r, ArrKind::Radarr);
    assert!(!offered(&r, film).await);
    watches_film(&four);
    assert!(offered(&r, film).await);
    four.lock().unwrap().movies.clear();
    // One that only does not answer may have it: the window says why nothing can go.
    four.lock().unwrap().broken = Some(("GET /movie", 500));
    assert!(offered(&r, film).await);
    r.world.lock().unwrap().movies.insert(1, entry);
    assert!(offered(&r, film).await);
    // No service of the kind.
    for s in r.svc.arr_list(&r.admin).unwrap() {
        r.svc.arr_delete(&r.admin, s.id.parse().unwrap()).unwrap();
    }
    assert!(!offered(&r, film).await);
}

#[tokio::test]
async fn whether_deleting_is_offered_is_told_to_administrators_only_and_soon() {
    let r = rig();
    let (_d, film, _path) = plain_film(&r);
    let anna = Actor {
        id: uid(),
        admin: false,
    };
    let no = r.svc.delete_offered(&anna, film, &no_limits()).await;
    assert_eq!(no, Err(Refusal::Engine(EngineError::Forbidden)));
    let hidden: Sight = Arc::new(|ids| Ok(ids.to_vec()));
    let no = r.svc.delete_offered(&r.admin, film, &hidden).await;
    assert_eq!(no, Err(Refusal::Engine(EngineError::NotFound)));
}

/// The library has two folders, and only one of the two copies was read so far.
#[tokio::test]
async fn a_second_copy_in_another_folder_of_the_library_keeps_both() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/movies");
    let second = std::env::temp_dir().join(format!("swiftly-second-{}", uid()));
    std::fs::create_dir_all(second.join("Film (1999)")).unwrap();
    let copy = second.join("Film (1999)/Film.mkv");
    std::fs::write(&copy, "x".repeat(1920)).unwrap();
    let roots = json!([d.root, second]).to_string();
    sql(&r, move |c| {
        c.execute("UPDATE library SET roots = ?1", [roots]).unwrap();
    });
    left_alone(&r, film, &path).await;
    assert_eq!(
        look(&r, film).await.why.code,
        Some(DeleteCode::FilePlaceUnclear)
    );
    assert!(copy.exists());
    std::fs::remove_dir_all(&second).unwrap();
}

/// What can not be told apart: the service deletes its own copy of the film, which the server never saw. The one of the library
/// stays, and nobody is told that it is gone. (Green from the start: `FileStillThere` always covered this.)
#[tokio::test]
async fn when_the_service_had_another_copy_after_all_nothing_is_called_deleted() {
    let r = rig();
    let (_d, film, path) = elsewhere(&r, "/old");
    let q = r.film(603);
    let done = delete(&r, film, |_| true).await.unwrap();
    assert_eq!(deleted(&r).len(), 1);
    assert!(there(&path) && r.store.movie_in_library(603).unwrap());
    assert!(!done.done && !done.item_gone, "{done:?}");
    assert_eq!((done.parts[0].files, done.parts[0].left), (0, 1));
    assert_eq!(done.parts[0].why.code, Some(DeleteCode::FileStillThere));
    assert!(r.svc.get(&r.admin, q.id).is_ok());
}

/// Two roots there, one folder here, and nothing that tells which of the two it is.
#[tokio::test]
async fn two_folders_that_fit_equally_well_prove_nothing() {
    let r = rig();
    let (_d, film, path) = elsewhere(&r, "/movies");
    r.world.lock().unwrap().root_folders = Some(vec!["/movies".into(), "/more".into()]);
    left_alone(&r, film, &path).await;
}

// ---- 3: a file with two seasons that does not go ----

/// Season 1 has a file of its own; season 2 is only in the file it shares with season 1.
fn season_two_only_shared(r: &Rig) -> (Disk, Id, String, String) {
    let d = Disk::new(r);
    let own = d.show(r, &[1]).remove(0);
    // Behind season 1 by its name: the engine takes the files in that order.
    let name = "Show/Two/Show - S01E02-S02E01.mkv";
    let both = d.file(r, first_episode(r), name, 1800);
    (d, show_id(r), own, both)
}

#[tokio::test]
async fn a_double_file_that_stays_leaves_both_seasons_open() {
    let r = rig();
    let (_d, show, own, both) = season_two_only_shared(&r);
    {
        let mut w = r.world.lock().unwrap();
        show_in(&mut w, &[(1, &own)]);
        w.import(1, &[(1, 2)], &both, How::ByHand);
        w.on_delete = Some(Box::new(|p| {
            if !p.contains("S02E01") {
                std::fs::remove_file(p).unwrap();
            }
        }));
    }
    let q = r.show(&[(1, 2), (2, 2)]);
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(!done.done && !there(&own) && there(&both), "{done:?}");
    let l: Vec<_> = done
        .parts
        .iter()
        .map(|x| (x.season, x.left, x.why.code))
        .collect();
    let why = Some(DeleteCode::FileStillThere);
    assert_eq!(l, [(Some(1), 1, why), (Some(2), 1, why)]);
    let left: Vec<u32> = r.get(q.id).seasons.iter().map(|s| s.season).collect();
    assert_eq!(left, [1, 2], "the file is there: {done:?}");
    assert_eq!(
        serde_json::to_value(&done.values).unwrap(),
        json!({"gone": 1, "left": 1})
    );
}

#[tokio::test]
async fn own_way_a_double_file_that_stays_leaves_both_seasons_open() {
    use std::os::unix::fs::PermissionsExt;
    let mut r = rig();
    r.svc = r.svc.clone().with_own_way(true);
    let (_d, show, own, both) = season_two_only_shared(&r);
    let q = r.show(&[(1, 2), (2, 2)]);
    let shut = Path::new(&both).parent().unwrap().to_owned();
    let set = |dir: &Path, mode| {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let watch = {
        let (own, shut) = (own.clone(), shut.clone());
        std::thread::spawn(move || {
            while Path::new(&own).exists() {
                std::thread::yield_now();
            }
            set(&shut, 0o555);
        })
    };
    let done = delete(&r, show, |x| x.files > 0 || !x.stays.is_empty())
        .await
        .unwrap();
    watch.join().unwrap();
    set(&shut, 0o755);
    if there(&both) {
        let l: Vec<_> = done.parts.iter().map(|x| (x.season, x.left)).collect();
        assert_eq!(l, [(Some(1), 1), (Some(2), 1)], "{done:?}");
        let left: Vec<u32> = r.get(q.id).seasons.iter().map(|s| s.season).collect();
        assert_eq!(left, [1, 2]);
    }
}

// ---- 4: a season that is still to come ----

#[tokio::test]
async fn deleting_season_one_leaves_an_empty_watched_season_two_watched() {
    let r = rig();
    let d = Disk::new(&r);
    let path = d.show(&r, &[1]).remove(0);
    let show = show_id(&r);
    {
        let mut w = r.world.lock().unwrap();
        let seasons =
            json!([{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 2, "monitored": true}]);
        let id = w.add(
            "series",
            json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": seasons}),
        );
        w.import(id, &[(1, 1)], &path, How::ByHand);
    }
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
    let watched = |r: &Rig| {
        let w = r.world.lock().unwrap();
        let s = &w.series[&1];
        let of = |n: usize| s["seasons"][n]["monitored"] == true;
        let episodes = w.episodes.values().filter(|e| e["seasonNumber"] == 2);
        let all = episodes.map(|e| e["monitored"] == true).collect::<Vec<_>>();
        (s["monitored"] == true, of(0), of(1), all)
    };
    assert_eq!(watched(&r), (true, false, true, vec![true, true]));
}

#[tokio::test]
async fn deleting_all_of_the_show_stops_the_season_that_is_still_to_come() {
    let r = rig();
    let d = Disk::new(&r);
    let path = d.show(&r, &[1]).remove(0);
    let show = show_id(&r);
    {
        let mut w = r.world.lock().unwrap();
        let seasons =
            json!([{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 2, "monitored": true}]);
        let id = w.add(
            "series",
            json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": seasons}),
        );
        w.import(id, &[(1, 1)], &path, How::ByHand);
    }
    let p = look(&r, show).await;
    let l: Vec<_> = p
        .parts
        .iter()
        .map(|x| (x.season, x.files, x.possible))
        .collect();
    assert_eq!(l, [(Some(1), 1, true), (Some(2), 0, true)]);
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    let w = r.world.lock().unwrap();
    assert_eq!(w.series[&1]["monitored"], false);
    assert!(w.episodes.values().all(|e| e["monitored"] == false));
}

// ---- 5: a link ----

#[tokio::test]
async fn a_link_is_not_deleted_through_a_service_either() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let far = d.root.join("far.mkv");
    std::fs::rename(&path, &far).unwrap();
    std::os::unix::fs::symlink(&far, &path).unwrap();
    stays_because(&r, film, &path, DeleteCode::FileLink).await;
    assert!(far.exists());
}

// ---- 6: the service fails although nothing is left on the disk ----

#[tokio::test]
async fn not_done_when_the_service_fails_at_a_file_that_is_gone_already() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    std::fs::remove_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    r.world.lock().unwrap().broken = Some(("DELETE /moviefile/11", 500));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!done.done, "{done:?}");
    assert_eq!(done.parts[0].why.code, Some(DeleteCode::ServiceGone));
}

// ---- 7: a file beside it without a name ----

#[tokio::test]
async fn a_file_beside_the_film_the_service_does_not_name_stops_the_delete() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().extras = Some(vec![json!({"movieId": 1, "movieFileId": 11})]);
    stays_because(&r, film, &path, DeleteCode::FolderUnclear).await;
}

// ---- 9: the server does not see the file, the service does ----

#[tokio::test]
async fn a_file_only_the_service_still_sees_is_not_ordered_away() {
    let r = rig();
    let (d, film, path) = elsewhere(&r, "/movies");
    let far = std::env::temp_dir().join(format!("swiftly-far-{}", uid()));
    std::fs::create_dir_all(&far).unwrap();
    std::fs::rename(Path::new(&path).parent().unwrap(), far.join("Film (1999)")).unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.root_folders = Some(vec!["/movies".into()]);
        w.mount = Some(("/movies".into(), far.to_str().unwrap().into()));
    }
    let _ = delete(&r, film, |_| true).await;
    assert_eq!(deleted(&r), Vec::<String>::new());
    std::fs::remove_dir_all(&far).unwrap();
    drop(d);
}

// ---- 11: an import under way ----

#[tokio::test]
async fn an_import_under_way_without_a_title_counts_as_work() {
    for name in [
        "ProcessMonitoredDownloads",
        "ManualImport",
        "DownloadedMoviesScan",
    ] {
        let r = rig();
        let (_d, film, path) = plain_film(&r);
        r.world.lock().unwrap().commands =
            vec![json!({"name": name, "status": "started", "body": {}})];
        let no = delete(&r, film, |_| true).await;
        assert!(there(&path) && r.changes().is_empty(), "{name}: {no:?}");
        assert_eq!(code(no.unwrap_err()), DeleteCode::ServiceBusy, "{name}");
    }
}

#[tokio::test]
async fn work_on_another_title_or_on_no_file_holds_nothing_up() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().commands = vec![
        json!({"name": "MoviesSearch", "status": "started", "body": {"movieIds": [9]}}),
        json!({"name": "RefreshMonitoredDownloads", "status": "queued", "body": {}}),
        json!({"name": "ProcessMonitoredDownloads", "status": "completed", "body": {}}),
    ];
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
}

#[tokio::test]
async fn a_file_that_was_brought_in_at_the_last_moment_is_not_called_deleted() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let new = d.root.join("Film (1999)/Film.better.mkv");
    let put = new.clone();
    r.world.lock().unwrap().after_delete = Some(Box::new(move |w| {
        std::fs::write(&put, "x".repeat(2000)).unwrap();
        w.import(1, &[(0, 0)], put.to_str().unwrap(), How::Fetched);
    }));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!there(&path) && new.exists());
    assert!(!done.done, "{done:?}");
}

// ---- the name of a download counts ----

fn loading(name: &str, season: u32) -> Value {
    json!({"id": 1, "seriesId": 1, "seasonNumber": season, "title": name, "downloadId": "A", "size": 10, "sizeleft": 4})
}

#[tokio::test]
async fn a_download_whose_name_speaks_of_another_season_is_not_cancelled_with_one() {
    for name in [
        "Show.S01-S02.1080p",
        "Show.S01E06-S02E03.1080p",
        "Show.S01-02.1080p",
        "Show S01+S02",
        "Show Season 1-2 Complete",
        "Show.Staffel.1-2.German",
    ] {
        let r = rig();
        let (_d, show, paths) = plain_show(&r);
        r.world.lock().unwrap().queue = vec![loading(name, 1)];
        let no = delete(&r, show, |x| x.season == Some(1)).await;
        assert_eq!(r.world.lock().unwrap().queue.len(), 1, "{name}: {no:?}");
        assert_eq!(
            code(no.unwrap_err()),
            DeleteCode::DownloadOtherSeason,
            "{name}"
        );
        assert!(there(&paths[0]) && r.changes().is_empty());
        let done = delete(&r, show, |x| x.season != Some(3)).await.unwrap();
        assert!(done.done && done.downloads == 1, "{name}: {done:?}");
    }
}

#[tokio::test]
async fn a_download_over_two_seasons_that_comes_in_between_is_not_cancelled_either() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    r.world.lock().unwrap().after_quiet = Some(Box::new(|w| {
        w.queue = vec![loading("Show.S01-S02.1080p", 1)];
    }));
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(!done.done && there(&paths[0]), "{done:?}");
    assert_eq!(done.parts[0].why.code, Some(DeleteCode::DownloadStuck));
    assert_eq!(r.world.lock().unwrap().queue.len(), 1);
}

// ---- 10: a request of the show that is being sent ----

/// The library knows the show by its TVDB number alone; the request has the one of TMDB.
#[tokio::test]
async fn a_request_is_not_sent_while_its_show_is_deleted() {
    let r = rig();
    let (_d, show, _) = plain_show(&r);
    sql(&r, |c| {
        c.execute("DELETE FROM provider_ref WHERE provider = 'tmdb'", [])
            .unwrap();
    });
    let q = r.show(&[(1, 2), (2, 2), (3, 2)]);
    r.world.lock().unwrap().late = true;
    let (done, _) = tokio::join!(delete(&r, show, |_| true), async {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        r.svc.dispatch(q.id).await
    });
    let done = done.unwrap();
    assert!(done.done, "{done:?}");
    let w = r.world.lock().unwrap();
    let sent: Vec<_> = w.changes.iter().filter(|c| c.starts_with("POST")).collect();
    assert!(sent.is_empty(), "{:?}", w.changes);
    assert_eq!(w.series[&1]["monitored"], false);
}

// ---- 13: a request nothing is coming for any more ----

/// A film with a file that is still being loaded better, as far as its request says.
fn film_loading(r: &Rig) -> (Disk, Id, String, Id) {
    let (d, film, path) = plain_film(r);
    let q = r.film(603).id;
    let (id, at) = (raw(q), raw(service_of(r, false)));
    sql(r, move |c| {
        let set = "UPDATE request SET state = 'processing', arr_id = 1, arr_service_id = ?2 WHERE id = ?1";
        c.execute(set, rusqlite::params![id, at]).unwrap();
    });
    (d, film, path, q)
}

#[test]
fn a_request_does_not_load_forever_after_a_restart_in_the_middle_of_a_delete() {
    let run = || {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(2).enable_all().build().unwrap()
    };
    let mut r = rig();
    let (_d, film, _, q) = film_loading(&r);
    r.world.lock().unwrap().late = true;
    let first = run();
    first.block_on(async {
        // Cut off as soon as it has written down what it does, however slow this machine is.
        let noted = || {
            let v = engine_domain::SettingRepo::get(&r.store, "requests.deleting").unwrap();
            v.is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
        };
        let begun = async {
            while film_watched(&r.world) || !noted() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let half = std::time::Duration::from_secs(20);
        tokio::select! {
            _ = delete(&r, film, |_| true) => panic!("it was too fast to be cut off"),
            cut = tokio::time::timeout(half, begun) => cut.expect("it never began"),
        }
    });
    first.shutdown_timeout(std::time::Duration::from_secs(2));
    assert!(!film_watched(&r.world), "it had begun");
    assert_eq!(r.state(q), RequestState::Processing);
    // The server starts again.
    r.svc = use_cases(&r.store, &r.world, &r.now);
    run().block_on(async { r.svc.poll_queue().await.unwrap() });
    assert_eq!(r.state(q), RequestState::Failed);
}

#[tokio::test]
async fn a_request_does_not_load_forever_after_a_delete_that_broke_off() {
    let r = rig();
    let (_d, film, path, q) = film_loading(&r);
    r.world.lock().unwrap().on_delete = Some(Box::new(|_| {}));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!done.done && there(&path) && !film_watched(&r.world));
    assert_eq!(r.state(q), RequestState::Failed);
}

// ---- 12: an administrator with limits ----

/// Everything but what lies in the other library, whose film has the same number.
#[tokio::test]
async fn a_copy_the_administrator_may_not_see_stays_and_is_not_named() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let private = Disk::new(&r);
    let twin = private.film(&r);
    let theirs = private.file(&r, twin, "Private (1999)/Private.mkv", 3840);
    let four = uhd(&r, ArrKind::Radarr);
    film_in(&mut four.lock().unwrap(), &theirs);
    let limits: Sight = Arc::new(move |ids| {
        let l = ids.iter().filter(|id| **id == twin);
        Ok(l.copied().collect())
    });
    let p = r.svc.preview_title(&r.admin, film, &limits).await.unwrap();
    let said = serde_json::to_string(&p).unwrap();
    assert!(!said.contains("Private"), "{said}");
    let l: Vec<_> = p
        .parts
        .iter()
        .map(|x| (x.quality, x.files, x.why.code))
        .collect();
    assert_eq!(l, [("hd", 1, None), ("4k", 0, Some(DeleteCode::Hidden))]);
    let ids = |l: &TitlePreview| l.parts.iter().map(|x| x.id.clone()).collect::<Vec<_>>();
    let two = ids(&p);
    let files = everything(&p, &two);
    let both = r
        .svc
        .delete_title(&r.admin, film, &p.fingerprint, &two, &files, &limits);
    assert_eq!(code(both.await.unwrap_err()), DeleteCode::Hidden);
    assert!(there(&path) && there(&theirs));
    let one = &two[..1];
    let done = r
        .svc
        .delete_title(&r.admin, film, &p.fingerprint, one, &files, &limits);
    let done = done.await.unwrap();
    assert!(done.done && !there(&path) && there(&theirs), "{done:?}");
    assert_eq!(four.lock().unwrap().movies[&1]["monitored"], true);
    // From the other side there is nothing to see.
    let no = r
        .svc
        .preview_title(&r.admin, twin, &limits)
        .await
        .unwrap_err();
    assert_eq!(no, Refusal::Engine(EngineError::NotFound));
}
