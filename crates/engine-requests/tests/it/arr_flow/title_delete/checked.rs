//! Deleting a title: what an independent check found. Other films in the folder, versions the library does not know, services that
//! break off, and the older way of deleting a request.

use super::*;

fn names(l: &[engine_requests::Stay]) -> Vec<String> {
    l.iter().map(|s| s.name.clone()).collect()
}

/// Two films in one folder; the name of the other one starts with the name of this one.
fn two_in_one_folder(r: &Rig) -> (Disk, Id, String) {
    let (d, film, path) = plain_film(r);
    let other = d.item(r, "movie", "film-604", None, json!({"tmdb": 604}));
    d.file(r, other, "Film (1999)/Film 2.mkv", 1280);
    for n in ["Film.de.srt", "Film 2.de.srt"] {
        std::fs::write(d.root.join("Film (1999)").join(n), "x").unwrap();
    }
    (d, film, path)
}

#[tokio::test]
async fn the_subtitle_of_another_film_in_the_folder_needs_a_tick() {
    let r = rig();
    let (_d, film, path) = two_in_one_folder(&r);
    let row = |n: &str| json!({"movieId": 1, "movieFileId": 11, "relativePath": n});
    r.world.lock().unwrap().extras = Some(vec![row("Film.de.srt"), row("Film 2.de.srt")]);
    let p = look(&r, film).await;
    assert_eq!(to_tick(&p), ["Film 2.de.srt"], "{p:?}");
    let no = delete(&r, film, |_| true).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::ListUnconfirmed);
    assert!(there(&path));
}

#[tokio::test]
async fn the_other_film_in_the_folder_is_named() {
    let r = rig();
    let (d, film, _) = two_in_one_folder(&r);
    std::fs::remove_file(d.root.join("Film (1999)/Film 2.de.srt")).unwrap();
    r.world.lock().unwrap().extras = Some(vec![]);
    let p = look(&r, film).await;
    let l = names(&p.parts[0].stays);
    assert!(l.contains(&"Film 2.mkv".to_owned()), "{l:?}");
}

#[tokio::test]
async fn a_version_the_library_has_not_read_yet_is_named() {
    let r = rig();
    let (d, film, _) = plain_film(&r);
    let more = d.root.join("Film (1999)/Film - 2160p.mkv");
    std::fs::write(&more, "x".repeat(3840)).unwrap();
    r.world.lock().unwrap().extras = Some(vec![]);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(more.exists());
    let l = [names(&p.parts[0].stays), names(&done.stays)];
    assert!(
        !done.done || l[1].iter().any(|n| n == "Film - 2160p.mkv"),
        "{l:?} {done:?}"
    );
}

#[tokio::test]
async fn a_version_called_missing_that_is_there_keeps_the_title() {
    let r = rig();
    let (d, film, _) = plain_film(&r);
    let more = d.file(&r, film, "Film UHD (1999)/Film.mkv", 3840);
    sql(&r, |c| {
        let n = c.execute("UPDATE file SET missing_since = 5 WHERE size = 3840", []);
        assert_eq!(n.unwrap(), 1);
    });
    let p = look(&r, film).await;
    let done = delete(&r, film, |x| x.possible).await.unwrap();
    assert!(there(&more));
    assert!(!done.item_gone || p.parts.len() > 1, "{p:?} {done:?}");
}

#[tokio::test]
async fn a_film_renamed_by_hand_is_not_called_deleted() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let new = d.root.join("Film (1999)/Film (1999).mkv");
    std::fs::rename(&path, &new).unwrap();
    r.world.lock().unwrap().extras = Some(vec![]);
    let p = look(&r, film).await;
    let no = delete(&r, film, |x| x.possible).await;
    assert!(new.exists());
    let said = no.as_ref().is_ok_and(|x| x.done && x.stays.is_empty());
    assert!(!said, "{p:?} {no:?}");
}

/// While such a file is there the title is not called done. In the own folder of the film that is every video the library has not
/// read: nobody knows yet whether it is the film under another title.
#[tokio::test]
async fn what_may_be_the_title_keeps_it_from_being_done() {
    for (name, code) in [
        ("Film - 2160p.mkv", DeleteCode::Unread),
        ("Holiday at the sea.mkv", DeleteCode::Unread),
    ] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let more = d.root.join("Film (1999)").join(name);
        std::fs::write(&more, "x").unwrap();
        r.world.lock().unwrap().extras = Some(vec![]);
        let p = look(&r, film).await;
        let l: Vec<_> = p.parts[0].stays.iter().map(|s| s.code()).collect();
        assert_eq!(l, [code], "{name}: {p:?}");
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(!there(&path) && more.exists());
        let left = (code == DeleteCode::Unread).then_some(DeleteCode::VersionLeft);
        assert_eq!((done.done, done.code), (left.is_none(), left), "{name}");
    }
}

#[tokio::test]
async fn a_service_that_refuses_to_stop_is_not_said_to_have_stopped() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().broken = Some(("PUT /movie/1", 500));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(there(&path) && r.world.lock().unwrap().movies[&1]["monitored"] == true);
    let text = done.text.clone().unwrap_or_default();
    assert!(!text.contains("sucht den Titel nicht mehr"), "{done:?}");
}

/// A request over two seasons, one of which was chosen, and the delete broke off.
#[tokio::test]
async fn a_request_with_one_season_deleted_does_not_wait_for_it_for_ever() {
    let r = rig();
    let (_d, show, _) = plain_show(&r);
    let q = r.show(&[(1, 2), (2, 2)]).id;
    let (id, at) = (raw(q), raw(service_of_tv(&r)));
    sql(&r, move |c| {
        let set = "UPDATE request SET state = 'processing', arr_id = 1, arr_service_id = ?2 WHERE id = ?1";
        c.execute(set, rusqlite::params![id, at]).unwrap();
    });
    r.world.lock().unwrap().on_delete = Some(Box::new(|_| {}));
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(!done.done);
    let now = r.get(q);
    assert!(
        now.state != RequestState::Processing || !now.seasons.iter().any(|s| s.season == 1),
        "{now:?}"
    );
}

fn service_of_tv(r: &Rig) -> Id {
    let l = r.svc.arr_list(&r.admin).unwrap();
    let s = l.iter().find(|s| s.kind == ArrKind::Sonarr && !s.is_4k);
    s.unwrap().id.parse().unwrap()
}

#[tokio::test]
async fn a_service_that_fails_while_a_file_that_is_gone_is_read_is_said() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    std::fs::remove_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    r.world.lock().unwrap().broken = Some(("GET /moviefile/11", 500));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!done.done, "{done:?}");
}

/// The server goes down in the middle, and a request that was never sent is left.
#[test]
fn after_a_restart_a_request_that_waits_does_not_load_the_title_again() {
    let run = || {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(2).enable_all().build().unwrap()
    };
    for state in ["approved", "available"] {
        let mut r = rig();
        let (_d, film, _) = plain_film(&r);
        let q = r.film(603).id;
        let (id, at) = (raw(q), raw(service_of(&r, false)));
        sql(&r, move |c| {
            let set = "UPDATE request SET state = ?2 WHERE id = ?1";
            c.execute(set, rusqlite::params![id, state]).unwrap();
            if state == "available" {
                let set = "UPDATE request SET arr_id = 1, arr_service_id = ?2 WHERE id = ?1";
                c.execute(set, rusqlite::params![id, at]).unwrap();
            }
        });
        r.world.lock().unwrap().late = true;
        let first = run();
        first.block_on(async {
            // Radarr was told to delete the file, and the file is still on the disk.
            let half = async {
                while !r.changes().iter().any(|c| c.starts_with("DELETE /moviefile/")) {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                done = delete(&r, film, |_| true) => panic!("it was too fast to be cut off: {done:?}"),
                () = half => {}
            }
        });
        first.shutdown_timeout(std::time::Duration::from_secs(2));
        assert!(r.world.lock().unwrap().movies[&1]["monitored"] == false);
        std::thread::sleep(std::time::Duration::from_millis(500));
        r.svc = use_cases(&r.store, &r.world, &r.now);
        // The scan after the start sees that the file is gone.
        sql(&r, |c| {
            c.execute("UPDATE file SET missing_since = 5", []).unwrap();
            c.execute("UPDATE item SET missing_since = 5", []).unwrap();
        });
        run().block_on(async {
            r.svc.poll_queue().await.unwrap();
            r.svc.evaluate_open().unwrap();
            r.round().await;
        });
        let again = r.world.lock().unwrap().movies[&1]["monitored"] == true;
        assert!(!again, "{state}: loaded again, {:?}", r.changes());
        assert_ne!(
            r.state(q),
            RequestState::Processing,
            "{state}: loads for ever"
        );
    }
}

/// A film that came through the request; its file is on the disk and in the library.
async fn fetched_film(r: &Rig) -> (Disk, String, Id) {
    let q = r.film(603);
    r.round().await;
    let d = Disk::new(r);
    let film = d.film(r);
    let path = d.file(r, film, "Film (1999)/Film.mkv", 1920);
    r.world
        .lock()
        .unwrap()
        .import(1, &[(0, 0)], &path, How::Fetched);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
    (d, path, q.id)
}

/// Deleting a title is released, deleting a request with its files is not: the older call `POST /requests/{id}/delete-files` looks
/// at less and has to stay shut.
fn only_the_new_lock(mut r: Rig) -> Rig {
    r.svc = r.svc.clone().with_released(Released {
        delete_title: true,
        ..engine_requests::RELEASED
    });
    r
}

#[tokio::test]
async fn the_older_way_leaves_a_strange_subtitle_alone_too() {
    let r = only_the_new_lock(rig());
    let (d, path, q) = fetched_film(&r).await;
    std::fs::write(d.root.join("Film (1999)/Urlaub.srt"), "x").unwrap();
    r.world.lock().unwrap().extras = Some(vec![
        json!({"movieId": 1, "movieFileId": 11, "relativePath": "Urlaub.srt"}),
    ]);
    let no = r.svc.delete_with_files(&r.admin, q, None).await;
    assert!(
        there(&path),
        "ordered away with the subtitle: {no:?} {:?}",
        r.changes()
    );
}

#[tokio::test]
async fn the_older_way_never_says_deleted_while_the_file_is_there() {
    let r = only_the_new_lock(rig());
    let (_d, path, q) = fetched_film(&r).await;
    r.world.lock().unwrap().on_delete = Some(Box::new(|_| {}));
    let done = r.svc.delete_with_files(&r.admin, q, None).await;
    assert!(there(&path));
    assert!(!done.as_ref().is_ok_and(|x| x.files), "{done:?}");
}

#[tokio::test]
async fn the_older_way_stops_a_running_download_too() {
    let r = only_the_new_lock(rig());
    let (_d, _path, q) = fetched_film(&r).await;
    r.world.lock().unwrap().queue = vec![
        json!({"id": 5, "movieId": 1, "title": "Better", "downloadId": "D", "size": 10, "sizeleft": 5}),
    ];
    let done = r.svc.delete_with_files(&r.admin, q, None).await;
    let left = r.world.lock().unwrap().queue.len();
    assert!(
        !done.is_ok_and(|x| x.files) || left == 0,
        "the download goes on"
    );
}

/// `season`, `cover`, `show` as the first word of a title is no word of a media program.
#[tokio::test]
async fn a_strange_subtitle_whose_title_begins_like_a_picture_is_not_taken_along() {
    let r = rig();
    let (d, film, _) = plain_film(&r);
    let n = "Season of the Witch (2011).de.srt";
    std::fs::write(d.root.join("Film (1999)").join(n), "x").unwrap();
    r.world.lock().unwrap().extras = Some(vec![
        json!({"movieId": 1, "movieFileId": 11, "relativePath": n}),
    ]);
    let p = look(&r, film).await;
    assert_eq!(to_tick(&p), [n], "{p:?}");
}

/// Somebody imports by hand while the file is being deleted, and it takes long: nobody knows yet for what.
#[tokio::test]
async fn an_import_that_begins_in_between_and_does_not_end_is_said() {
    let film_of = |n: i64| json!({"files": [{"path": "/x/a.mkv", "movieId": n}]});
    let mut all = tokio::task::JoinSet::new();
    for (name, body, done) in [
        ("ManualImport", json!({}), false),
        ("ManualImport", film_of(1), false),
        ("DownloadedMoviesScan", json!({}), false),
        // Surely of another film, or nothing that brings a file of its own accord.
        ("ManualImport", film_of(9), true),
        ("ProcessMonitoredDownloads", json!({}), true),
        ("RssSync", json!({}), true),
    ] {
        all.spawn(async move {
            let r = rig();
            let (_d, film, path) = plain_film(&r);
            let row = json!({"name": name, "status": "started", "body": body});
            let begins = row.clone();
            r.world.lock().unwrap().after_delete =
                Some(Box::new(move |w| w.commands = vec![begins]));
            let x = delete(&r, film, |_| true).await.unwrap();
            assert!(!there(&path));
            assert_eq!(x.done, done, "{row}: {x:?}");
            if !done {
                assert_eq!(x.parts[0].why.code, Some(DeleteCode::ServiceBusy), "{row}");
            }
        });
    }
    while let Some(one) = all.join_next().await {
        one.unwrap();
    }
}

/// A request over two seasons is one request: every part says which ones it means, so that nobody counts it twice.
#[tokio::test]
async fn the_parts_say_which_requests_they_mean() {
    let r = rig();
    let (_d, show, _) = plain_show(&r);
    let both = r.show(&[(1, 2), (2, 2)]).id.to_string();
    let p = serde_json::to_value(look(&r, show).await).unwrap();
    let of = |season: u32| {
        let l = p["parts"].as_array().unwrap();
        let x = l.iter().find(|x| x["season"] == season).unwrap();
        (x["requests"].clone(), x["requestIds"].clone())
    };
    assert_eq!(of(1), (json!(1), json!([both])), "{p}");
    assert_eq!(of(2), of(1), "the same one");
    assert_eq!(of(3), (json!(0), json!([])));
}

/// Radarr took the order and the file is still seen: "nothing was deleted yet" may be wrong in the next moment. When Radarr refused
/// it, it is right.
#[tokio::test]
async fn nothing_deleted_yet_is_said_only_when_the_service_refused() {
    for taken in [true, false] {
        let r = rig();
        let (_d, film, path) = plain_film(&r);
        {
            let mut w = r.world.lock().unwrap();
            w.on_delete = taken.then(|| Box::new(|_: &str| {}) as _);
            w.broken = (!taken).then_some(("DELETE /moviefile/11", 500));
        }
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(!done.done && there(&path));
        let want = if taken {
            DeleteCode::DeleteUnfinished
        } else {
            DeleteCode::DeleteStopped
        };
        assert_eq!(done.code, Some(want), "{done:?}");
    }
}

/// A restart ends the requests in the note, so nothing may stand there before Radarr confirmed that it stopped.
#[tokio::test]
async fn a_request_stays_loading_when_the_server_goes_down_before_the_service_confirmed() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let q = r.film(603).id;
    let (id, at) = (raw(q), raw(service_of(&r, false)));
    sql(&r, move |c| {
        let set = "UPDATE request SET state = 'processing', arr_id = 1, arr_service_id = ?2 WHERE id = ?1";
        c.execute(set, rusqlite::params![id, at]).unwrap();
    });
    // What the note says at the moment Radarr is told to stop, before it answered.
    let seen = Arc::new(std::sync::Mutex::new(None));
    let (store, out) = (r.store.clone(), Arc::clone(&seen));
    r.world.lock().unwrap().after_quiet = Some(Box::new(move |_| {
        let note = engine_domain::SettingRepo::get(&store, "requests.deleting").unwrap();
        *out.lock().unwrap() = Some(note.unwrap_or(json!({})));
    }));
    assert!(delete(&r, film, |_| true).await.unwrap().done);
    assert!(!there(&path));
    assert_eq!(*seen.lock().unwrap(), Some(json!({})));
}

/// What a media program or Jellyfin puts beside a film or an episode belongs to it: it goes without a tick. The made service here leaves
/// it, and the answer says so.
#[tokio::test]
async fn what_belongs_to_the_same_file_needs_no_tick() {
    let mut all = tokio::task::JoinSet::new();
    for name in [
        "@.nfo",
        "@-thumb.jpg",
        "@-poster.jpg",
        "@.jpg",
        "@.srt",
        "@.de.srt",
        "@.de.forced.srt",
        "poster.jpg",
        "folder.jpg",
        "@.trickplay/320 - 10x10/0.jpg",
    ] {
        for show in [false, true] {
            all.spawn(belongs(name, show));
        }
    }
    while let Some(one) = all.join_next().await {
        one.unwrap();
    }
}

async fn belongs(name: &str, show: bool) {
    let r = rig();
    let (_d, item, path) = if show {
        let (d, item, l) = plain_show(&r);
        (d, item, l[0].clone())
    } else {
        plain_film(&r)
    };
    let path = Path::new(&path);
    let stem = path.file_stem().unwrap().to_str().unwrap();
    let below = name.replace('@', stem);
    let file = path.parent().unwrap().join(&below);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    if !show {
        r.world.lock().unwrap().extras = Some(vec![
            json!({"movieId": 1, "movieFileId": 11, "relativePath": below}),
        ]);
    }
    let p = look(&r, item).await;
    assert!(p.parts.iter().all(|x| x.possible), "{name} {show}: {p:?}");
    // Sonarr clearly reads nothing in these: not listed, but named.
    let of_season = show && ["folder.jpg", "poster.jpg"].contains(&name);
    let named = |l: &[engine_requests::Stay]| l.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    let want: &[&str] = if of_season { &[name] } else { &[] };
    assert_eq!(named(&p.parts[0].stays), want, "{name}: {p:?}");
    assert!(
        p.parts[1..].iter().all(|x| x.stays.is_empty()),
        "{name}: {p:?}"
    );
    assert!(to_tick(&p).is_empty(), "{name} {show}: {p:?}");
    let done = delete(&r, item, |_| true).await.unwrap();
    assert!(done.done, "{name} {show}: {done:?}");
    assert_eq!(named(&done.stays), want, "{name}: {done:?}");
    if of_season {
        assert!(done.left.is_empty() && file.exists(), "{name}: {done:?}");
        return;
    }
    // A folder of preview pictures is one entry.
    let entry = below.split('/').next().unwrap();
    let left: Vec<_> = done.left.iter().map(|x| x.path.as_str()).collect();
    assert!(
        left.len() == 1 && left[0].ends_with(entry),
        "{name}: {left:?}"
    );
    assert!(file.exists());
}

/// Of the videos the library has not read only the one whose name says another season does not keep it open.
#[tokio::test]
async fn a_video_of_another_season_does_not_keep_this_one_open() {
    for (name, open) in [
        ("S01E09.mkv", true),
        ("Other name 1x09.mkv", true),
        ("S02E09.mkv", false),
        ("Holiday at the sea.mkv", true),
    ] {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let more = Path::new(&paths[0]).with_file_name(name);
        std::fs::write(&more, "x").unwrap();
        let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
        assert!(more.exists());
        assert_eq!(done.done, !open, "{name}: {done:?} {:?}", d.root);
    }
}

/// A version whose title ends like the name of an extra: the scan keeps it as a short film beside the film, but it is the film,
/// before the scan as after it. A trailer that was read does not hold the film up.
#[tokio::test]
async fn a_version_the_scan_took_for_an_extra_keeps_the_film_from_being_done() {
    for (name, read, is_film) in [
        ("The.Big.Short.mkv", false, true),
        ("The.Big.Short.mkv", true, true),
        ("The Big_Short.mkv", true, true),
        ("The.Big.Short-trailer.mkv", true, false),
        ("shorts/The.Big.Short.mkv", true, false),
    ] {
        let r = rig();
        let d = Disk::new(&r);
        let film = d.film(&r);
        let folder = "The Big Short (2015)";
        let path = d.file(
            &r,
            film,
            &format!("{folder}/The Big Short (2015).mkv"),
            1920,
        );
        let more = if read {
            let extra = d.item(&r, "extra", "extra-1", Some(film), json!({}));
            d.file(&r, extra, &format!("{folder}/{name}"), 1280)
        } else {
            let more = d.root.join(folder).join(name);
            std::fs::write(&more, "x").unwrap();
            more.to_string_lossy().into_owned()
        };
        {
            let mut w = r.world.lock().unwrap();
            film_in(&mut w, &path);
            w.extras = Some(vec![]);
        }
        let want = if is_film {
            DeleteCode::Unread
        } else {
            DeleteCode::Extra
        };
        let p = look(&r, film).await;
        let l: Vec<_> = p.parts[0].stays.iter().map(|s| s.code()).collect();
        assert_eq!(l, [want], "{name} {read}: {p:?}");
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(!there(&path) && there(&more), "{name}");
        let left = is_film.then_some(DeleteCode::VersionLeft);
        assert_eq!((done.done, done.code), (!is_film, left), "{name}");
    }
}

/// Radarr takes everything that is no video to it for something of the film, and deletes it with the film, whatever it says about it
/// now: with its next look into the folder it has it. What may be another film stops the delete; anything else needs a tick.
#[tokio::test]
async fn what_nobody_knows_beside_a_film_stops_the_delete() {
    for name in [
        // The scan reads these as the film, Radarr does not know them as videos.
        "Film.f4v",
        "Film.m2t",
        "Film.mts",
        "Film.tp",
        "Film.mpe",
        "Film - 2160p.f4v",
        "Holiday/2019.f4v",
        "Film.xyz",
        "Film",
        "Film.mkv.partial~",
        "movie.xyz",
        "Urlaub.rar",
        "Film.2160p.r00",
        "Film.2160p.h265",
        "Film.mkv.part",
    ] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let more = d.root.join("Film (1999)").join(name);
        std::fs::create_dir_all(more.parent().unwrap()).unwrap();
        std::fs::write(&more, "x").unwrap();
        let row = json!({"movieId": 1, "movieFileId": 11, "relativePath": name});
        for keeps in [Some(vec![row]), Some(vec![]), None] {
            r.world.lock().unwrap().extras = keeps.clone();
            let p = look(&r, film).await;
            let is_film = [
                "f4v", "m2t", "mts", "tp", "mpe", "rar", "r00", "h265", "part",
            ]
            .iter();
            if is_film.clone().any(|e| name.ends_with(&format!(".{e}"))) {
                assert!(!p.possible, "{name} {keeps:?}: {p:?}");
                assert_eq!(p.why.code, Some(DeleteCode::FileBesideUnsafe), "{name}");
                let file = more.file_name().unwrap().to_str().unwrap();
                assert!(p.why.why.as_ref().unwrap().contains(file), "{name}");
                assert!(p.parts[0].list.is_empty(), "nothing to tick: {p:?}");
                assert!(delete_ticked(&r, film, |_| true).await.is_err());
            } else {
                assert_eq!(to_tick(&p), [name], "{keeps:?}: {p:?}");
            }
            assert!(delete(&r, film, |_| true).await.is_err());
            assert!(there(&path) && more.exists() && r.changes().is_empty());
        }
        // Somebody puts it elsewhere.
        std::fs::remove_file(&more).unwrap();
        r.world.lock().unwrap().extras = Some(vec![]);
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(done.done && !there(&path), "{name}: {done:?}");
    }
}

/// A second version both sides know as a video never goes along: the film goes, and the version is named.
#[tokio::test]
async fn a_version_everybody_knows_as_a_video_is_only_named() {
    for name in [
        "Film 4K.mp4",
        "Film.mp4",
        "Film.qt",
        "Film.mk3d",
        "Film.iso",
    ] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let more = d.root.join("Film (1999)").join(name);
        std::fs::write(&more, "x").unwrap();
        r.world.lock().unwrap().extras = Some(vec![]);
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(!there(&path) && more.exists(), "{name}");
        assert_eq!(
            (done.done, done.code),
            (false, Some(DeleteCode::VersionLeft)),
            "{name}"
        );
    }
}

/// Sonarr never says what it keeps. What nobody knows is asked for with every season, whatever season its name says: by its records Sonarr
/// can keep it with another one. Another episode stops them.
#[tokio::test]
async fn what_nobody_knows_beside_an_episode_stops_its_season() {
    for (name, one, two) in [
        ("Show/Season 1/e1.f4v", true, true),
        ("Show/Season 1/Show S01E01.f4v", true, true),
        ("Show/Show S01E01.f4v", true, true),
        ("Show/2019-03-05/notes.txt", true, true),
        ("Show/Season 1/e1.xyz", true, true),
        ("Show/Season 1/notes.xyz", true, true),
        ("Show/Season 1/Urlaub.srt", true, true),
        ("Show/Season 1/notes.txt", true, true),
        ("Show/notes.xyz", true, true),
        ("Show/Season 2/notes.xyz", true, true),
        ("Show/Season 2/Show S02E09.xyz", true, true),
        ("Show/Season 1/Show S02E09.f4v", true, true),
        ("Show/Season 1/Show S01E01.mts", true, true),
    ] {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let more = d.root.join(name);
        std::fs::create_dir_all(more.parent().unwrap()).unwrap();
        std::fs::write(&more, "x").unwrap();
        let p = look(&r, show).await;
        for (season, locked) in [(1, one), (2, two)] {
            let part = p.parts.iter().find(|x| x.season == Some(season)).unwrap();
            let is_video = name.ends_with(".f4v") || name.ends_with(".mts");
            assert_eq!(
                part.possible,
                !(locked && is_video),
                "{name} {season}: {part:?}"
            );
            if locked && !is_video {
                let below = name.strip_prefix("Show/").unwrap();
                let l: Vec<_> = part.list.iter().filter(|x| x.needs_tick).collect();
                assert!(l.len() == 1 && l[0].path == below, "{name}: {l:?}");
            } else if locked {
                assert_eq!(part.why.code, Some(DeleteCode::FileBesideUnsafe));
                let file = more.file_name().unwrap().to_str().unwrap();
                assert!(part.why.why.as_ref().unwrap().contains(file), "{name}");
            }
            let done = delete(&r, show, |x| x.season == Some(season)).await;
            assert_eq!(done.is_err(), locked, "{name} {season}: {done:?}");
            assert_eq!(there(&paths[season as usize - 1]), locked, "{name}");
        }
        assert!(more.exists());
    }
}

/// A show with one episode in each of these seasons, in the library and in Sonarr, with the files under these names.
pub(super) fn show_named(r: &Rig, seasons: &[(u32, String)]) -> (Disk, Id, Vec<String>) {
    let d = Disk::new(r);
    drop(d.show(r, &[]));
    let show = show_id(r);
    let mut paths = Vec::new();
    for (n, name) in seasons {
        let n = *n;
        let s = d.item(r, "season", &format!("show-{n}"), Some(show), json!({}));
        let e = d.item(r, "episode", &format!("show-{n}-1"), Some(s), json!({}));
        sql(r, move |c| {
            c.execute(
                "INSERT INTO season(item_id,number) VALUES (?1,?2)",
                rusqlite::params![raw(s), n],
            )
            .unwrap();
            c.execute(
                "INSERT INTO episode(item_id,number,season_number) VALUES (?1,1,?2)",
                rusqlite::params![raw(e), n],
            )
            .unwrap();
        });
        paths.push(d.file(r, e, name, 1920));
    }
    let numbers = seasons.iter().map(|(n, _)| *n);
    let l: Vec<(u32, &str)> = numbers.zip(paths.iter().map(String::as_str)).collect();
    show_in(&mut r.world.lock().unwrap(), &l);
    (d, show, paths)
}

/// An episode in a form Sonarr does not know, of a season that is not chosen, goes with that season only.
#[tokio::test]
async fn an_unknown_file_of_another_season_does_not_stop_this_one() {
    let r = rig();
    let names = [1, 2].map(|n| (n, format!("Show/Season {n}/Show - S0{n}E01.mkv")));
    let (d, show, paths) = show_named(&r, &names);
    let more = d.root.join("Show/Season 2/Show - S02E01.f4v");
    std::fs::write(&more, "x").unwrap();
    let p = look(&r, show).await;
    let l: Vec<_> = p.parts.iter().map(|x| (x.season, x.possible)).collect();
    assert_eq!(l, [(Some(1), true), (Some(2), false)], "{p:?}");
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && !there(&paths[0]), "{done:?}");
    assert!(there(&paths[1]) && more.exists());
}

fn put(folder: &Path, names: &[&str], stem: &str) -> Vec<String> {
    let mut out = Vec::new();
    for n in names {
        let below = n.replace('*', stem);
        let file = folder.join(&below);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "x").unwrap();
        out.push(below);
    }
    out
}

/// Radarr takes along what is no video in the folder of the film. It does not see what the system keeps there.
fn takes_all_beside(video: &str) {
    fn empty(dir: &Path) {
        for e in std::fs::read_dir(dir).unwrap() {
            let (path, name) = {
                let e = e.unwrap();
                (e.path(), e.file_name().into_string().unwrap())
            };
            // Nor what is in these: `DiskScanService.FilterPaths`.
            let left_out = ["Thumbs.db", "@eaDir", "extrafanart"].contains(&name.as_str());
            if name.starts_with('.') || left_out {
                continue;
            }
            if name.ends_with(".trickplay") {
                std::fs::remove_dir_all(&path).unwrap();
            } else if path.is_dir() {
                empty(&path);
            } else if !name.ends_with(".mkv") {
                std::fs::remove_file(&path).unwrap();
            }
        }
    }
    std::fs::remove_file(video).unwrap();
    empty(Path::new(video).parent().unwrap());
}

/// The folder of a film as each of these leaves it, `*` is the name of the video: they still go, called like the folder or like
/// the release.
#[tokio::test]
async fn an_ordinary_folder_of_a_film_goes_on_being_deleted() {
    let radarr: &[&str] = &[
        "poster.jpg",
        "fanart.jpg",
        "movie.nfo",
        "movie.xml",
        "*.nfo",
        "*.nfo-orig",
        "*.jpg",
        "*.de.srt",
        "*.en.forced.srt",
        "*.1.en.srt",
        "*.2.en.srt",
    ];
    let jellyfin: &[&str] = &[
        "folder.jpg",
        "backdrop.jpg",
        "backdrop2.jpg",
        "logo.png",
        "landscape.jpg",
        "thumb.jpg",
        "disc.png",
        "theme.mp3",
        "*-poster.jpg",
        "*.en.sdh.srt",
        "*.pt-BR.srt",
        "*.trickplay/320 - 10x10/0.jpg",
    ];
    let kodi: &[&str] = &[
        "banner.jpg",
        "clearart.png",
        "clearlogo.png",
        "characterart.png",
        "extrafanart/fanart1.jpg",
        "extrathumbs/thumb1.jpg",
        "*.nfo",
        "*-fanart.jpg",
        "*-clearlogo.png",
        "*.edl",
    ];
    let tiny_media_manager: &[&str] = &[
        "keyart.jpg",
        "movieset-poster.jpg",
        "*.nfo",
        "*-poster.jpg",
        "*-fanart.jpg",
        "*-banner.jpg",
        "*-landscape.jpg",
        "*-thumb.jpg",
        "*-discart.png",
        "*-mediainfo.xml",
        "*.de.srt",
    ];
    let release: &[&str] = &[
        "*.nfo",
        "*.sfv",
        "*.url",
        "*.idx",
        "*.sub",
        "*.de.ac3",
        "Subs/2_English.srt",
        "Subs/*/3_German.srt",
    ];
    // Radarr never sees these.
    let systems: &[&str] = &[
        ".DS_Store",
        "._*.mkv.nfo",
        "Thumbs.db",
        "@eaDir/*.mkv/SYNOVIDEO_VIDEO_SCREENSHOT.jpg",
        "@eaDir/*.mkv@SynoEAStream",
    ];
    // Trailers and samples are no second film. Windows writes `desktop.ini` on every share.
    let extras: &[&str] = &[
        "poster.jpg",
        "movie.nfo",
        "Subs/2_English.srt",
        "desktop.ini",
        "Subs/desktop.ini",
        "*-trailer.mkv",
        "trailers/Teaser.mkv",
        "Sample/film-sample.mkv",
    ];
    let programs = [radarr, jellyfin, kodi, tiny_media_manager, release, extras];
    let named = "Film (1999)";
    let released = "Film.1999.German.DL.1080p.BluRay.x264-GRP";
    for (folder, stem) in [(named, named), (named, released), (released, released)] {
        for lists in programs.iter().map(|p| vec![*p]).chain([programs.to_vec()]) {
            for says in [true, false] {
                let r = rig();
                let d = Disk::new(&r);
                let film = d.film(&r);
                let path = d.file(&r, film, &format!("{folder}/{stem}.mkv"), 1920);
                film_in(&mut r.world.lock().unwrap(), &path);
                let dir = d.root.join(folder);
                put(&dir, systems, stem);
                let mut rows = Vec::new();
                for n in lists.iter().flat_map(|l| put(&dir, l, stem)) {
                    // Radarr leaves out these folders, and a video is never something beside another.
                    if says && !n.starts_with("extrafanart/") && !n.ends_with(".mkv") {
                        rows.push(json!({"movieId": 1, "movieFileId": 11, "relativePath": n}));
                    }
                }
                {
                    let mut w = r.world.lock().unwrap();
                    w.extras = Some(rows);
                    w.on_delete = Some(Box::new(takes_all_beside));
                }
                let p = look(&r, film).await;
                assert!(
                    to_tick(&p).is_empty(),
                    "{folder}/{stem} {lists:?}: {:?}",
                    to_tick(&p)
                );
                assert!(p.possible, "{folder}/{stem} {lists:?}: {:?}", p.why);
                let stays =
                    |l: &[engine_requests::Stay]| l.iter().all(|s| s.name.ends_with(".mkv"));
                assert!(p.parts.iter().all(|x| stays(&x.stays)), "{p:?}");
                let done = delete(&r, film, |_| true).await.unwrap();
                assert!(!there(&path), "{folder}/{stem}: {done:?}");
                // Until the library has read it a trailer with the name of the film may be a version of it.
                let unread = lists.contains(&extras);
                assert_eq!(done.done, !unread, "{folder}/{stem}: {done:?}");
                assert!(done.gone.iter().all(|x| x.listed), "{done:?}");
                assert!(done.left.is_empty(), "{done:?}");
            }
        }
    }
}

/// The same for a show, one season after the other: with folders for the seasons, with one per release, and all in one folder.
#[tokio::test]
async fn an_ordinary_folder_of_a_show_goes_on_being_deleted_season_by_season() {
    let of_show: &[&str] = &[
        "tvshow.nfo",
        "poster.jpg",
        "fanart.jpg",
        "fanart2.jpg",
        "banner.jpg",
        "folder.jpg",
        "logo.png",
        "clearlogo.png",
        "landscape.jpg",
        "theme.mp3",
        "season01-poster.jpg",
        "season02-poster.jpg",
        "season01-banner.jpg",
        "season-specials-poster.jpg",
        "season-all-poster.jpg",
        "extrafanart/fanart1.jpg",
        "desktop.ini",
        "trailers/Teaser.mkv",
    ];
    let of_folder: &[&str] = &["season.nfo", "folder.jpg", "poster.jpg", "desktop.ini"];
    let of_episode: &[&str] = &[
        "*.nfo",
        "*.nfo-orig",
        "*.jpg",
        "*-thumb.jpg",
        "*-mediainfo.xml",
        "*.edl",
        "*.de.srt",
        "*.en.forced.srt",
        "*.1.en.srt",
        "*.2.en.srt",
        "*.trickplay/320 - 10x10/0.jpg",
        "@eaDir/*.mkv/SYNOVIDEO_VIDEO_SCREENSHOT.jpg",
    ];
    let release = "Show.S0#E01.German.1080p.WEB.H264-GRP";
    for at in [
        "Show (2020)/Season 0#/Show (2020) - S0#E01 - Pilot WEBDL-1080p.mkv".to_owned(),
        format!("Show/Season #/{release}.mkv"),
        format!("Show/{release}/{release}.mkv"),
        "Show/Show - S0#E01.mkv".to_owned(),
    ] {
        let r = rig();
        let names = [1, 2].map(|n| (n, at.replace('#', &n.to_string())));
        let (d, show, paths) = show_named(&r, &names);
        let top = d.root.join(at.split('/').next().unwrap());
        for s in r.world.lock().unwrap().series.values_mut() {
            s["path"] = json!(top);
        }
        put(&top, of_show, "");
        for path in paths.iter().map(Path::new) {
            let stem = path.file_stem().unwrap().to_str().unwrap();
            let dir = path.parent().unwrap();
            put(dir, of_episode, stem);
            if dir != top {
                put(dir, of_folder, "");
            }
        }
        // Sonarr takes along what it keeps with the episode.
        r.world.lock().unwrap().on_delete = Some(Box::new(|p: &str| {
            let path = Path::new(p);
            let stem = path.file_stem().unwrap().to_str().unwrap();
            for e in std::fs::read_dir(path.parent().unwrap()).unwrap() {
                let e = e.unwrap();
                let its = e.file_name().to_str().unwrap().starts_with(stem);
                if its && e.file_type().unwrap().is_file() {
                    std::fs::remove_file(e.path()).unwrap();
                }
            }
        }));
        let p = look(&r, show).await;
        let l: Vec<_> = (p.parts.iter())
            .map(|x| (x.season, x.possible, &x.why.why))
            .collect();
        assert!(l.iter().all(|x| x.1), "{at}: {l:?}");
        assert!(to_tick(&p).is_empty(), "{at}: {:?}", to_tick(&p));
        // The trailer beside episodes that lie in the folder of the show itself.
        // And the pictures of a season, when Sonarr reads nothing in them.
        let stay = ["Teaser.mkv", "folder.jpg", "poster.jpg"];
        let known = |x: &PartView| x.stays.iter().all(|s| stay.contains(&s.name.as_str()));
        assert!(p.parts.iter().all(known), "{p:?}");
        // `Season 02/season.nfo` is episode 2 counted through to Sonarr: it is named with season 1, and needs no tick. In the folder of
        // a release it does.
        for (n, other) in [(1, &paths[1]), (2, &paths[0])] {
            let dir = Path::new(other).parent().unwrap();
            let below = dir.strip_prefix(&top).unwrap().to_str().unwrap();
            let l = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
            let l = l.list.iter().filter(|x| x.needs_tick);
            let l: Vec<_> = l.map(|x| x.path.clone()).collect();
            // It reads a number in the folder of these: then their names do not count.
            let want: &[&str] = if below.starts_with("Show.S") {
                &["folder.jpg", "poster.jpg", "season.nfo"]
            } else if below.starts_with("Season 0") {
                // It reads `02` as an episode counted through, and this show has no such numbers: no clear answer, so they cost a tick.
                &["folder.jpg", "poster.jpg"]
            } else {
                &[]
            };
            let mut want: Vec<_> = want.iter().map(|x| format!("{below}/{x}")).collect();
            // `season02-poster.jpg` was seen to stay at a real Sonarr, a banner was not.
            want.extend((n == 2).then(|| "season01-banner.jpg".to_owned()));
            assert_eq!(l, want, "{at} {n}");
            let part = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
            let named = |x: &Listed| x.path == format!("{below}/season.nfo");
            // In `Season 2 season` it clearly reads nothing.
            let read = dir != top && !at.starts_with("Show/Season #/");
            assert_eq!(part.list.iter().any(named), read, "{at} {n}");
        }
        let one = |x: &PartView| x.season == Some(1);
        let done = delete_ticked(&r, show, one).await.unwrap();
        assert!(done.done && !there(&paths[0]), "{at}: {done:?}");
        assert!(done.gone.iter().all(|x| x.listed), "{at}: {done:?}");
        // Everything of the other season is still there.
        let second = Path::new(&paths[1]);
        let stem = second.file_stem().unwrap().to_str().unwrap();
        for n in of_episode {
            let file = second.with_file_name("").join(n.replace('*', stem));
            assert!(file.exists(), "{at}: {file:?}");
        }
        assert!(there(&paths[1]) && top.join("season02-poster.jpg").exists());
        let two = |x: &PartView| x.season == Some(2);
        let done = delete_ticked(&r, show, two).await.unwrap();
        assert!(done.done && !there(&paths[1]), "{at}: {done:?}");
    }
}

/// What only looks like something of the film: it needs a tick, listed by Radarr or not.
#[tokio::test]
async fn what_may_be_of_something_else_needs_a_tick() {
    for name in [
        "RARBG.txt",
        "Film.txt",
        "Film.de.txt",
        "release.nfo",
        ".plexmatch",
        "Film.Reloaded.srt",
        "Film.2003.srt",
        "Film.2.srt",
        "Film.2.en.srt",
        "Film 2.en.srt",
        "Film German.srt",
        "Film.German.srt",
        "Film.it.srt",
        "Subs/Urlaub.srt",
        "Film-part2.sfv",
        "Subs/notes.txt",
        "Subs/Urlaub/2_English.srt",
        "theme.flac",
    ] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        put(&d.root.join("Film (1999)"), &[name], "");
        let row = json!({"movieId": 1, "movieFileId": 11, "relativePath": name});
        for keeps in [vec![row], vec![]] {
            r.world.lock().unwrap().extras = Some(keeps);
            let p = look(&r, film).await;
            assert_eq!(to_tick(&p), [name], "{p:?}");
            assert!(delete(&r, film, |_| true).await.is_err());
            assert!(there(&path) && r.changes().is_empty(), "{name}");
        }
    }
}

/// A picture for the folder, or a subtitle in the one for subtitles, may as well be of the other video in it.
#[tokio::test]
async fn what_names_no_video_needs_a_tick_while_two_are_there() {
    for name in ["poster.jpg", "movie.nfo", "Subs/2_English.srt"] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let more = d.root.join("Film (1999)/Film - 2160p.mkv");
        std::fs::write(&more, "x").unwrap();
        put(&d.root.join("Film (1999)"), &[name], "");
        r.world.lock().unwrap().extras = Some(vec![]);
        let p = look(&r, film).await;
        assert_eq!(to_tick(&p), [name], "{p:?}");
        assert!(delete(&r, film, |_| true).await.is_err() && there(&path));
        std::fs::remove_file(&more).unwrap();
        assert!(delete(&r, film, |_| true).await.unwrap().done, "{name}");
        assert!(!there(&path));
    }
}

/// A trailer the library has read is no second film either.
#[tokio::test]
async fn a_trailer_that_was_read_does_not_lock_the_picture_of_the_folder() {
    for name in ["Film-trailer.mkv", "trailers/Teaser.mkv", "trailer.mkv"] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let extra = d.item(&r, "extra", "extra-1", Some(film), json!({}));
        let more = d.file(&r, extra, &format!("Film (1999)/{name}"), 1280);
        let names = ["poster.jpg", "movie.nfo", "Subs/2_English.srt"];
        put(&d.root.join("Film (1999)"), &names, "");
        r.world.lock().unwrap().extras = Some(vec![]);
        let p = look(&r, film).await;
        assert!(p.possible, "{name}: {:?}", p.why);
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(
            done.done && !there(&path) && there(&more),
            "{name}: {done:?}"
        );
    }
}

/// Both versions in one folder, each at its Radarr. Radarr takes the picture of the folder along with the one that goes: it needs a
/// tick, the answer names it, and the other version stays.
#[tokio::test]
async fn the_picture_of_two_versions_in_one_folder_needs_a_tick() {
    for both in [false, true] {
        let r = rig();
        let four = uhd(&r, ArrKind::Radarr);
        let d = Disk::new(&r);
        let film = d.film(&r);
        let hd = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
        let k4 = d.file(&r, film, "Film (1999)/Film - 2160p.mkv", 3840);
        let dir = d.root.join("Film (1999)");
        for (w, path) in [(&r.world, &hd), (&four, &k4)] {
            let mut w = w.lock().unwrap();
            film_in(&mut w, path);
            let row = |n: String| json!({"movieId": 1, "movieFileId": 11, "relativePath": n});
            let names = put(&dir, &["movie.nfo", "poster.jpg"], "");
            w.extras = Some(names.into_iter().map(row).collect());
            let dir = dir.clone();
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                for n in ["movie.nfo", "poster.jpg"] {
                    let _ = std::fs::remove_file(dir.join(n));
                }
            }));
        }
        let p = look(&r, film).await;
        assert!(p.parts.iter().all(|x| x.possible), "{p:?}");
        assert_eq!(to_tick(&p), ["movie.nfo", "poster.jpg"], "{p:?}");
        let pick = |x: &PartView| both || x.quality == "hd";
        assert!(delete(&r, film, pick).await.is_err() && there(&hd));
        let done = delete_ticked(&r, film, pick).await.unwrap();
        assert!(done.done && !there(&hd), "{done:?}");
        assert_eq!(there(&k4), !both);
        let mut want = vec![
            ("Film.mkv", true),
            ("movie.nfo", true),
            ("poster.jpg", true),
        ];
        if both {
            want.insert(0, ("Film - 2160p.mkv", true));
        }
        let gone: Vec<_> = done
            .gone
            .iter()
            .map(|x| (x.path.as_str(), x.listed))
            .collect();
        assert_eq!(gone, want, "{done:?}");
        assert!(done.left.is_empty(), "{done:?}");
    }
}

/// The folder of the library itself: the ones of all other films lie in it, and nobody read those.
#[tokio::test]
async fn a_film_right_in_the_folder_of_the_library_stays() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film.mkv", 1920);
    std::fs::remove_file(d.root.join("other.txt")).unwrap();
    film_in(&mut r.world.lock().unwrap(), &path);
    for keeps in [Some(vec![]), None] {
        r.world.lock().unwrap().extras = keeps;
        let p = look(&r, film).await;
        assert_eq!(p.why.code, Some(DeleteCode::FolderUnclear), "{p:?}");
        assert!(delete(&r, film, |_| true).await.is_err() && there(&path));
    }
}

/// A film in two parts: the subtitle of one goes with that one, a subtitle for both needs a tick.
#[tokio::test]
async fn a_film_in_two_parts() {
    for (name, locked) in [("Film cd1.de.srt", false), ("Film.de.srt", true)] {
        let r = rig();
        let d = Disk::new(&r);
        let film = d.film(&r);
        let path = d.file(&r, film, "Film (1999)/Film cd1.avi", 1920);
        let more = d.root.join("Film (1999)/Film cd2.avi");
        std::fs::write(&more, "x").unwrap();
        film_in(&mut r.world.lock().unwrap(), &path);
        put(&d.root.join("Film (1999)"), &[name], "");
        r.world.lock().unwrap().extras = Some(vec![]);
        let p = look(&r, film).await;
        assert_eq!(!to_tick(&p).is_empty(), locked, "{name}: {p:?}");
        let done = delete(&r, film, |_| true).await;
        assert_eq!((done.is_err(), there(&path)), (locked, locked), "{name}");
        // The other part is never called deleted.
        assert!(more.exists() && !done.is_ok_and(|x| x.done), "{name}");
    }
}

/// What the library read as an extra, and what lies in a folder for extras, stays and locks nothing while Radarr does not keep it.
#[tokio::test]
async fn an_extra_in_a_form_radarr_does_not_know_locks_only_when_radarr_keeps_it() {
    for (name, read) in [("Film-trailer.f4v", true), ("trailers/Teaser.f4v", false)] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        let at = format!("Film (1999)/{name}");
        let more = d.root.join(&at);
        std::fs::create_dir_all(more.parent().unwrap()).unwrap();
        if read {
            let extra = d.item(&r, "extra", "extra-1", Some(film), json!({}));
            d.file(&r, extra, &at, 1280);
        } else {
            std::fs::write(&more, "x").unwrap();
        }
        let row = json!({"movieId": 1, "movieFileId": 11, "relativePath": name});
        r.world.lock().unwrap().extras = Some(vec![row]);
        let p = look(&r, film).await;
        assert_eq!(p.why.code, Some(DeleteCode::FileBesideUnsafe), "{name}");
        r.world.lock().unwrap().extras = Some(vec![]);
        delete(&r, film, |_| true).await.unwrap();
        assert!(!there(&path) && more.exists(), "{name}");
    }
}
