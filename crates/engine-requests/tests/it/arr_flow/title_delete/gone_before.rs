//! What was asked for, came and is gone again: it no longer stands in the window as asked for. And "is looked for" only while
//! the service really searches.

use super::*;

const HOURS: i64 = 2 * 3_600_000;

/// The file at `path` went by hand: from the disk, from the service, and the scan has seen it.
fn went_by_hand(r: &Rig, w: &Shared, path: &str) {
    std::fs::remove_file(path).unwrap();
    {
        let mut w = w.lock().unwrap();
        let of = |f: &Value| f["path"] == path;
        let ids: Vec<i64> = w
            .files
            .iter()
            .filter(|f| of(f))
            .filter_map(|f| f["id"].as_i64())
            .collect();
        assert!(!ids.is_empty(), "{path} is not with the service");
        w.files.retain(|f| !of(f));
        for e in w.episodes.values_mut() {
            if ids.iter().any(|n| e["episodeFileId"] == *n) {
                e["hasFile"] = json!(false);
                e["episodeFileId"] = json!(0);
            }
        }
    }
    let path = path.to_owned();
    sql(r, move |c| {
        let n = c.execute("UPDATE file SET missing_since = 1 WHERE id IN (SELECT f.id FROM file f JOIN dir d ON d.id = f.dir_id WHERE d.path || '/' || f.name = ?1)", [path]).unwrap();
        assert_eq!(n, 1);
    });
}

/// By season: how many requests, looked for by its tick, really searched for.
fn told(p: &TitlePreview) -> Vec<(Option<u32>, usize, bool, bool)> {
    let of = |x: &PartView| (x.season, x.requests, x.watched, x.searching);
    p.parts.iter().map(of).collect()
}

/// Seasons 1 to 3 are here, 1 and 2 were asked for and came.
fn asked_and_here(r: &Rig) -> (Disk, Id, Vec<String>, Id) {
    let (d, show, paths) = plain_show(r);
    let q = r.show(&[(1, 1), (2, 1)]).id;
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q), RequestState::Available);
    (d, show, paths, q)
}

#[tokio::test]
async fn a_season_that_came_and_went_by_hand_is_not_asked_for_any_more() {
    let r = rig();
    let (_d, show, paths, q) = asked_and_here(&r);
    r.later(HOURS);
    went_by_hand(&r, &r.world, &paths[0]);
    let l = told(&look(&r, show).await);
    let season = |n, requests| (Some(n), requests, true, false);
    assert_eq!(l, [season(1, 0), season(2, 1), season(3, 0)]);
    // Looking changed nothing: not the request, and nothing at Sonarr.
    assert_eq!(r.get(q).seasons.len(), 2);
    assert!(r.changes().is_empty(), "{:?}", r.changes());
    // It can be asked for again.
    let new = r.show(&[(1, 1)]);
    assert_ne!(new.id, q);
    assert_eq!(told(&look(&r, show).await)[0].1, 1);
}

#[tokio::test]
async fn a_season_that_went_minutes_after_it_came_is_not_asked_for_either() {
    let r = rig();
    let (_d, show, paths, _) = asked_and_here(&r);
    went_by_hand(&r, &r.world, &paths[0]);
    let l = told(&look(&r, show).await);
    assert_eq!((l[0].1, l[1].1), (0, 1));
}

#[tokio::test]
async fn of_a_film_in_two_versions_only_the_one_that_went_is_open_again() {
    let r = rig();
    let (_d, film, [hd, _], four, asked) = both_versions(&r).await;
    for w in [&r.world, &four] {
        w.lock().unwrap().queue.clear();
    }
    r.svc.evaluate_open().unwrap();
    assert_eq!(asked.map(|q| r.state(q)), [RequestState::Available; 2]);
    r.later(HOURS);
    went_by_hand(&r, &r.world, &hd);
    let p = look(&r, film).await;
    let l: Vec<_> = p.parts.iter().map(|x| (x.quality, x.requests)).collect();
    assert_eq!(l, [("hd", 0), ("4k", 1)]);
    assert_ne!(r.film_in(false).id, asked[0]);
    assert_eq!(r.film_in(true).id, asked[1]);
}

#[tokio::test]
async fn a_disk_that_is_away_takes_no_request_back() {
    let r = rig();
    let (d, show, _, q) = asked_and_here(&r);
    r.later(HOURS);
    let away = d.root.with_extension("away");
    std::fs::rename(&d.root, &away).unwrap();
    std::fs::create_dir(&d.root).unwrap();
    let l = told(&look(&r, show).await);
    let again = r.show(&[(1, 1)]).id;
    std::fs::remove_dir(&d.root).unwrap();
    std::fs::rename(&away, &d.root).unwrap();
    assert_eq!((l[0].1, l[1].1), (1, 1));
    assert_eq!(again, q);
}

/// Season 1 went by hand long ago, season 2 goes here: nothing of the request is left that counts.
#[tokio::test]
async fn a_request_goes_with_the_last_season_that_is_here() {
    let r = rig();
    let (_d, show, paths, q) = asked_and_here(&r);
    r.later(HOURS);
    went_by_hand(&r, &r.world, &paths[0]);
    let done = delete(&r, show, |x| x.season == Some(2)).await.unwrap();
    assert!(done.done && done.requests == 1, "{done:?}");
    assert!(r.svc.get(&r.admin, q).is_err());
}

#[tokio::test]
async fn only_a_search_that_runs_is_told_as_one() {
    let r = rig();
    let (_d, show, _, _) = asked_and_here(&r);
    let of = |name: &str, status: &str, body: Value| json!({"name": name, "status": status, "body": body});
    let second = {
        let w = r.world.lock().unwrap();
        let mut l = w.episodes.values();
        l.find(|e| e["seasonNumber"] == 2).unwrap()["id"].clone()
    };
    let (none, all) = ([false; 3], [true; 3]);
    let two = [false, true, false];
    for (command, want) in [
        (
            of(
                "SeasonSearch",
                "started",
                json!({"seriesId": 1, "seasonNumber": 2}),
            ),
            two,
        ),
        (
            of(
                "SeasonSearch",
                "completed",
                json!({"seriesId": 1, "seasonNumber": 2}),
            ),
            none,
        ),
        (
            of(
                "SeasonSearch",
                "started",
                json!({"seriesId": 9, "seasonNumber": 2}),
            ),
            none,
        ),
        (
            of("EpisodeSearch", "queued", json!({"episodeIds": [second]})),
            two,
        ),
        (of("SeriesSearch", "started", json!({"seriesId": 1})), all),
        (of("MissingEpisodeSearch", "started", json!({})), all),
        (of("RefreshSeries", "started", json!({"seriesId": 1})), none),
    ] {
        r.world.lock().unwrap().commands = vec![command.clone()];
        let p = look(&r, show).await;
        let l: Vec<bool> = p.parts.iter().map(|x| x.searching).collect();
        assert_eq!(l, want, "{command}");
    }
    // What is not ticked there is not searched for.
    {
        let mut w = r.world.lock().unwrap();
        w.series.get_mut(&1).unwrap()["seasons"][0]["monitored"] = json!(false);
        for e in w.episodes.values_mut().filter(|e| e["seasonNumber"] == 1) {
            e["monitored"] = json!(false);
        }
        w.commands = vec![of("SeriesSearch", "started", json!({"seriesId": 1}))];
    }
    let l = told(&look(&r, show).await);
    assert_eq!((l[0].3, l[1].3), (false, true));
}

/// Each of the two answers only once both were asked: one after another nobody would.
#[tokio::test]
async fn all_services_are_asked_at_the_same_time_what_they_search_for() {
    let r = rig();
    let (_d, film, _, four, _) = both_versions(&r).await;
    let both = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    for w in [&r.world, &four] {
        let mut w = w.lock().unwrap();
        w.commands =
            vec![json!({"name": "MoviesSearch", "status": "started", "body": {"movieIds": [1]}})];
        w.together = Some(std::sync::Arc::clone(&both));
    }
    let p = look(&r, film).await;
    let l: Vec<bool> = p.parts.iter().map(|x| x.searching).collect();
    assert_eq!(l, [true, true]);
}

/// The way to end it: the season alone, by the person's own press.
#[tokio::test]
async fn a_season_that_is_only_ticked_in_sonarr_is_unticked_there_and_nothing_else() {
    let r = rig();
    let (_d, show, paths, _) = asked_and_here(&r);
    r.later(HOURS);
    went_by_hand(&r, &r.world, &paths[0]);
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && done.requests == 0, "{done:?}");
    assert!(there(&paths[1]) && there(&paths[2]));
    let ticked: Vec<bool> = {
        let w = r.world.lock().unwrap();
        let l = w.series[&1]["seasons"].as_array().unwrap();
        l.iter().map(|s| s["monitored"] == true).collect()
    };
    assert_eq!(ticked, [false, true, true]);
}
