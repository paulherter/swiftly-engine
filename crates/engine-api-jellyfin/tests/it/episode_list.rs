//! `/Shows/{id}/Episodes` and `/Seasons` answer what the apps ask for, like Jellyfin's
//! `TvShowsController`. Android TV asks from the chosen episode on and plays the first row, Swiftfin
//! takes the neighbours of an episode as "previous" and "next".
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use common::*;
use engine_domain::*;
use serde_json::Value;

struct Show {
    w: World,
    tok: String,
    series: Id,
    seasons: Vec<Id>,
    eps: Vec<Id>,
}

/// Two seasons with three and `second` episodes; the titles run against the airing order.
async fn show_with(second: u32) -> Show {
    let w = world();
    let n = |s, e| {
        Some(Numbers {
            season: Some(s),
            episode: e,
            ..Numbers::default()
        })
    };
    let l = w.lib_shows;
    let mut batch = vec![item(l, ItemKind::Series, "Long", "l", None, None, vec![])];
    for s in 1..=2u32 {
        batch.push(item(
            l,
            ItemKind::Season,
            &format!("Season {s}"),
            &format!("l:s{s}"),
            Some(ParentRef::InBatch(0)),
            n(s, None),
            vec![],
        ));
    }
    for (s, count) in [(1u32, 3u32), (2, second)] {
        for e in 1..=count {
            batch.push(item(
                l,
                ItemKind::Episode,
                &format!("{:05} S{s}E{e}", 90_000 - s * 10_000 - e),
                &format!("l:s{s}e{e}"),
                Some(ParentRef::InBatch(s as usize)),
                n(s, Some(e)),
                vec![],
            ));
        }
    }
    let ids = ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let tok = w.login("alice").await;
    Show {
        w,
        tok,
        series: ids[0],
        seasons: ids[1..3].to_vec(),
        eps: ids[3..].to_vec(),
    }
}

impl Show {
    async fn ask(&self, uri: &str) -> Value {
        let r = self.w.send(get(uri).token(&self.tok)).await;
        assert_eq!(r.status, 200, "{uri}");
        r.json()
    }
    async fn episodes(&self, q: &str) -> Value {
        self.ask(&format!("/Shows/{}/Episodes?{q}", self.series))
            .await
    }
}

/// `S1E2` and so on.
fn short(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let n = i["Name"].as_str().unwrap();
            n.split_once(' ').map_or(n, |x| x.1).to_owned()
        })
        .collect()
}

#[tokio::test]
async fn start_item_id_begins_at_that_episode() {
    let s = show_with(3).await;
    let v = s
        .episodes(&format!("startItemId={}&limit=2", s.eps[2]))
        .await;
    assert_eq!(short(&v), ["S1E3", "S2E1"]);
    assert_eq!(v["TotalRecordCount"], 4);
    // An episode this series does not have: nothing, never S1E1.
    let v = s.episodes(&format!("startItemId={}", s.w.ep1)).await;
    assert!(short(&v).is_empty(), "{v}");
}

#[tokio::test]
async fn adjacent_to_gives_previous_self_next() {
    let s = show_with(3).await;
    let v = s
        .episodes(&format!("adjacentTo={}&limit=3", s.eps[1]))
        .await;
    assert_eq!(short(&v), ["S1E1", "S1E2", "S1E3"]);
    // Across the border of a season when no season is given.
    let v = s.episodes(&format!("adjacentTo={}", s.eps[2])).await;
    assert_eq!(short(&v), ["S1E2", "S1E3", "S2E1"]);
}

#[tokio::test]
async fn adjacent_at_the_first_and_last_episode() {
    let s = show_with(3).await;
    let v = s.episodes(&format!("adjacentTo={}", s.eps[0])).await;
    assert_eq!(short(&v), ["S1E1", "S1E2"]);
    let v = s.episodes(&format!("adjacentTo={}", s.eps[5])).await;
    assert_eq!(short(&v), ["S2E2", "S2E3"]);
}

#[tokio::test]
async fn paging_echoes_start_and_keeps_the_total() {
    let s = show_with(3).await;
    let v = s.episodes("startIndex=1&limit=2").await;
    assert_eq!(short(&v), ["S1E2", "S1E3"]);
    assert_eq!(v["StartIndex"], 1);
    assert_eq!(v["TotalRecordCount"], 6);
}

#[tokio::test]
async fn season_number_works_like_season_id() {
    let s = show_with(3).await;
    let by_id = s.episodes(&format!("seasonId={}", s.seasons[1])).await;
    let by_no = s.episodes("season=2").await;
    assert_eq!(short(&by_no), ["S2E1", "S2E2", "S2E3"]);
    assert_eq!(short(&by_id), short(&by_no));
    assert!(short(&s.episodes("season=9").await).is_empty());
}

#[tokio::test]
async fn missing_special_and_neighbour_filters_of_the_seasons() {
    let s = show_with(3).await;
    assert!(short(&s.episodes("isMissing=true").await).is_empty());
    assert_eq!(short(&s.episodes("isMissing=false").await).len(), 6);
    let seasons = |q: String| format!("/Shows/{}/Seasons?{q}", s.series);
    let v = s.ask(&seasons("isSpecialSeason=true".into())).await;
    assert_eq!(v["TotalRecordCount"], 0);
    let v = s.ask(&seasons("isMissing=true".into())).await;
    assert_eq!(v["TotalRecordCount"], 0);
    let v = s.ask(&seasons(format!("adjacentTo={}", s.w.season1))).await;
    assert_eq!(v["TotalRecordCount"], 0);
    let v = s
        .ask(&seasons(format!("adjacentTo={}", s.seasons[0])))
        .await;
    assert_eq!(v["TotalRecordCount"], 2);
}

#[tokio::test]
async fn a_shuffle_has_every_episode_once() {
    let s = show_with(40).await;
    let mut got = short(&s.episodes("sortBy=Random").await);
    let mut aired = short(&s.episodes("").await);
    assert_ne!(got, aired);
    got.sort();
    aired.sort();
    assert_eq!(got, aired);
}

#[tokio::test]
async fn a_daily_show_has_all_its_episodes() {
    let s = show_with(1100).await;
    let v = s.episodes("startIndex=1100&limit=5").await;
    assert_eq!(v["TotalRecordCount"], 1103);
    assert_eq!(short(&v), ["S2E1098", "S2E1099", "S2E1100"]);
}

#[tokio::test]
async fn sort_name_on_episodes_is_airing_order() {
    let s = show_with(3).await;
    let ask = |sort: &str, order: &str| {
        format!(
            "/Items?ParentId={}&Recursive=true&IncludeItemTypes=Episode&SortBy={sort}&SortOrder={order}",
            s.series
        )
    };
    let v = s.ask(&ask("SortName", "Ascending")).await;
    assert_eq!(short(&v), ["S1E1", "S1E2", "S1E3", "S2E1", "S2E2", "S2E3"]);
    let v = s.ask(&ask("SortName", "Descending")).await;
    assert_eq!(short(&v)[0], "S2E3");
    // `Name` is the title alone.
    let v = s.ask(&ask("Name", "Ascending")).await;
    assert_eq!(short(&v)[0], "S2E3");
}
