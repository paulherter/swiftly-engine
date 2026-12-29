//! Probes of an independent check, red before their correction. Its `c3` (a hard link under another folder) is not here: that stays
//! as it is and is told in docs/LIMITATIONS.md.

use engine_domain::SettingRepo;

use super::review::deleted;
use super::*;

/// NFS answers from its memory for up to a minute, so a deleted file is seen for longer than the engine waits. The folder stays,
/// empty, as Radarr leaves it. docs/API.md: "read the preview again and offer the rest; a second delete finishes it".
#[tokio::test]
async fn c1_a_file_seen_for_longer_than_the_wait_can_be_finished_by_a_second_delete() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().on_delete = Some(Box::new(|p| {
        let p = p.to_owned();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(9));
            std::fs::remove_file(p).unwrap();
        });
    }));
    let first = delete(&r, film, |_| true).await.unwrap();
    println!("first: {first:?}");
    assert!(!first.done);
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert!(!there(&path), "it did go");
    let p = look(&r, film).await;
    println!("second look: {p:?}");
    assert!(p.possible, "a dead end: {p:?}");
    assert!(delete(&r, film, |_| true).await.unwrap().done);
}

/// The same, with a server that sees it at once: the wait is not the reason for the first half of c1.
#[tokio::test]
async fn c1b_control_the_empty_folder_alone_is_no_trouble_in_one_go() {
    let r = rig();
    let (_d, film, _) = plain_film(&r);
    assert!(delete(&r, film, |_| true).await.unwrap().done);
}

/// The folder carries the TMDB number, so the next scan reads every video in it as this film (`keys::movie_logical`).
#[tokio::test]
async fn c2_a_video_in_a_folder_with_the_number_of_the_film_keeps_it_from_being_done() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999) {tmdb-603}/Film (1999).mkv", 1920);
    film_in(&mut r.world.lock().unwrap(), &path);
    r.world.lock().unwrap().extras = Some(vec![]);
    let more = d.root.join("Film (1999) {tmdb-603}/tvs-flm-4k.mkv");
    std::fs::write(&more, "x").unwrap();
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(more.exists() && !there(&path));
    assert!(!done.done, "called done: {done:?}");
}

/// Deletes that were refused before anything was told leave no note behind, however many run at once: with a note left the next
/// look at the queue ends the request, although nothing was deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn c4_refused_deletes_at_the_same_time_leave_no_note() {
    no_note_left(8).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c4b_two_refused_deletes_at_the_same_time_leave_no_note() {
    no_note_left(2).await;
}

async fn no_note_left(many: i64) {
    let r = Arc::new(rig());
    let d = Disk::new(&r);
    let mut films = Vec::new();
    for n in 700..700 + many {
        let id = d.item(&r, "movie", &format!("film-{n}"), None, json!({"tmdb": n}));
        let path = d.file(&r, id, &format!("F{n}/F{n}.mkv"), 1000 + n);
        let mut w = r.world.lock().unwrap();
        let m = w.add(
            "movie",
            json!({"tmdbId": n, "title": "F", "monitored": true}),
        );
        w.import(m, &[(0, 0)], &path, How::ByHand);
        drop(w);
        let q = r.film(n).id;
        let (q2, at) = (raw(q), raw(service_of(&r, false)));
        sql(&r, move |c| {
            let set = "UPDATE request SET state = 'processing', arr_id = ?3, arr_service_id = ?2 WHERE id = ?1";
            c.execute(set, rusqlite::params![q2, at, m]).unwrap();
        });
        films.push((id, q));
    }
    for round in 0..150 {
        let mut all = tokio::task::JoinSet::new();
        for (film, _) in films.clone() {
            let r = Arc::clone(&r);
            all.spawn(async move {
                r.world.lock().unwrap().broken = Some(("GET /command", 500));
                delete(&r, film, |_| true).await
            });
        }
        while let Some(x) = all.join_next().await {
            assert!(x.unwrap().is_err(), "refused");
        }
        assert!(deleted(&r).is_empty());
        let note = SettingRepo::get(&r.store, "requests.deleting").unwrap();
        if note.as_ref().is_some_and(|n| *n != json!({})) {
            r.svc.poll_queue().await.unwrap();
            let l: Vec<_> = films.iter().map(|(_, q)| r.state(*q)).collect();
            panic!("round {round}: a note is left, {note:?}, requests now {l:?}");
        }
    }
}

/// Preview pictures a Jellyfin beside us keeps with the episodes; the scanner of the engine knows such folders and skips them.
#[tokio::test]
async fn c5_preview_pictures_of_jellyfin_do_not_lock_a_show() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let dir = Path::new(&paths[0]).with_extension("trickplay");
    std::fs::create_dir_all(dir.join("320 - 10x10")).unwrap();
    std::fs::write(dir.join("320 - 10x10/0.jpg"), "x").unwrap();
    let p = look(&r, show).await;
    let l: Vec<_> = p.parts.iter().map(|x| (x.season, x.why.code)).collect();
    assert!(p.parts.iter().all(|x| x.possible), "{l:?}");
}

/// Radarr refuses to stop looking: it goes on loading, so the request must not say that nothing comes any more.
#[tokio::test]
async fn c6_a_request_whose_service_still_looks_is_not_ended() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let q = r.film(603).id;
    let (id, at) = (raw(q), raw(service_of(&r, false)));
    sql(&r, move |c| {
        let set = "UPDATE request SET state = 'processing', arr_id = 1, arr_service_id = ?2 WHERE id = ?1";
        c.execute(set, rusqlite::params![id, at]).unwrap();
    });
    r.world.lock().unwrap().broken = Some(("PUT /movie/1", 500));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert_eq!(done.parts[0].why.code, Some(DeleteCode::StillWatched));
    assert!(there(&path) && r.world.lock().unwrap().movies[&1]["monitored"] == true);
    assert_eq!(r.state(q), RequestState::Processing, "{:?}", r.get(q));
}

/// An episode without the name of the show, as many name them inside the folder of the show: the next scan reads it as this show.
#[tokio::test]
async fn c7_an_unread_episode_without_the_name_of_the_show_keeps_the_season_from_being_done() {
    let r = rig();
    let (d, show, _) = plain_show(&r);
    let more = d.root.join("Show/Season 1/S01E09.mkv");
    std::fs::write(&more, "x").unwrap();
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(more.exists());
    assert!(!done.done, "called done: {done:?}");
}
