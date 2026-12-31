//! A series somebody is through with, and its next season is not out yet but asked for: the old seasons go, the wait stays.

use super::*;

const HOURS: i64 = 2 * 3_600_000;

/// Seasons 1 to 4 are here and Sonarr knows a fifth without a file, which was asked for and sent. `asked`: the requests of the seasons
/// that are here, each of another person; `next`: what the last one is for.
async fn waiting_for_five(asked: &[&[u32]], next: &[u32]) -> (Rig, Disk, Id, Vec<String>, Vec<Id>) {
    let r = rig();
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2, 3, 4]);
    {
        let mut w = r.world.lock().unwrap();
        let l: Vec<Value> = (1..=5)
            .map(|n| json!({"seasonNumber": n, "monitored": n != 5}))
            .collect();
        let id = w.add(
            "series",
            json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": l}),
        );
        for (n, path) in (1..).zip(&paths) {
            w.import(id, &[(n, 1)], path, How::ByHand);
        }
    }
    let mut ids = Vec::new();
    for seasons in asked.iter().chain([&next]) {
        let l: Vec<(u32, u32)> = seasons.iter().map(|n| (*n, 1)).collect();
        ids.push(r.show(&l).id);
    }
    let owners: Vec<_> = ids.iter().map(|q| (raw(*q), raw(uid()))).collect();
    sql(&r, move |c| {
        for (q, who) in owners {
            let set = "UPDATE request SET user_id = ?2 WHERE id = ?1";
            assert_eq!(c.execute(set, rusqlite::params![q, who]).unwrap(), 1);
        }
    });
    r.svc.evaluate_open().unwrap();
    r.round().await;
    assert!(watched(&r)[4], "season 5 was sent");
    let show = show_id(&r);
    (r, d, show, paths, ids)
}

/// By season: ticked in Sonarr, with every episode of it.
fn watched(r: &Rig) -> Vec<bool> {
    let w = r.world.lock().unwrap();
    let l = w.series[&1]["seasons"].as_array().unwrap();
    l.iter()
        .map(|s| {
            let on = s["monitored"] == true;
            let mut of = (w.episodes.values()).filter(|e| e["seasonNumber"] == s["seasonNumber"]);
            assert!(of.all(|e| (e["monitored"] == true) == on), "{s}");
            on
        })
        .collect()
}

fn seasons(r: &Rig, q: Id) -> Vec<u32> {
    r.get(q).seasons.iter().map(|s| s.season).collect()
}

async fn two_to_four_go(r: &Rig, show: Id, paths: &[String]) {
    let done = delete(r, show, |x| matches!(x.season, Some(2..=4)))
        .await
        .unwrap();
    assert!(done.done && !done.item_gone, "{done:?}");
    let here: Vec<bool> = paths.iter().map(|p| there(p)).collect();
    assert_eq!(here, [true, false, false, false]);
    // Also hours and some rounds later: nothing of what went is fetched again.
    for _ in 0..3 {
        assert_eq!(watched(r), [true, false, false, false, true]);
        assert_eq!(r.world.lock().unwrap().series[&1]["monitored"], true);
        r.later(HOURS);
        r.svc.evaluate_open().unwrap();
        r.round().await;
    }
}

#[tokio::test]
async fn the_seasons_that_are_seen_go_and_the_next_one_is_still_waited_for() {
    let (r, _d, show, paths, ids) = waiting_for_five(&[&[1, 2], &[3, 4]], &[5]).await;
    two_to_four_go(&r, show, &paths).await;
    assert_eq!(seasons(&r, ids[0]), [1], "the rest of it is here");
    assert_eq!(r.state(ids[0]), RequestState::Available);
    assert!(
        r.svc.get(&r.admin, ids[1]).is_err(),
        "nothing of it is left"
    );
    assert_eq!(seasons(&r, ids[2]), [5]);
    assert_eq!(r.state(ids[2]), RequestState::Processing);
}

/// The same when one request is for a season that goes and for the one to come.
#[tokio::test]
async fn one_request_over_what_goes_and_what_comes_waits_for_the_rest() {
    let (r, _d, show, paths, ids) = waiting_for_five(&[&[1]], &[4, 5]).await;
    two_to_four_go(&r, show, &paths).await;
    assert_eq!(seasons(&r, ids[0]), [1]);
    assert_eq!(seasons(&r, ids[1]), [5]);
    let state = r.state(ids[1]);
    assert!(state == RequestState::Processing, "{state:?}");
}

/// And without any request for what is here: nobody else's matters.
#[tokio::test]
async fn nobody_asked_for_what_goes() {
    let (r, _d, show, paths, ids) = waiting_for_five(&[], &[5]).await;
    two_to_four_go(&r, show, &paths).await;
    assert_eq!(seasons(&r, ids[0]), [5]);
    assert_eq!(r.state(ids[0]), RequestState::Processing);
}
