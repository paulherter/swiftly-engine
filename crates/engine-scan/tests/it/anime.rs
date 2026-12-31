#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Anime names in the scan plan: absolute-only files stay as stand-in episodes, unnumbered
//! specials get the next free number of season 0.

use crate::common::*;
use engine_domain::{ItemKind, LibraryKind};

type Row = (Option<u32>, Option<u32>, Option<u32>, bool);

fn scan(files: &[&str]) -> Rig {
    let r = rig();
    let t = Tmp::new("anime");
    for f in files {
        t.file(f, b"x");
    }
    library(&r, LibraryKind::Shows, &[&t.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    r
}

fn row(r: &Rig, title: &str) -> Row {
    let e = items(r, ItemKind::Episode)
        .into_iter()
        .find(|e| e.title == title)
        .unwrap_or_else(|| panic!("no episode {title}"));
    let n = e.numbers.unwrap();
    (n.season, n.episode, n.abs_episode, n.abs_provisional)
}

#[test]
fn abs_only_file_in_a_series_folder_is_kept_as_a_stand_in() {
    let r = scan(&[
        "Show/[Grp] Show - 105 [7620E503].mkv",
        "Show/[Grp] Show - 106 - The Title [ABCD1234].mkv",
    ]);
    assert_eq!(items(&r, ItemKind::Series).len(), 1);
    let eps = items(&r, ItemKind::Episode);
    assert_eq!(eps.len(), 2);
    assert_eq!(
        row(&r, "Episode 105"),
        (Some(1), Some(105), Some(105), true)
    );
    assert_eq!(row(&r, "The Title"), (Some(1), Some(106), Some(106), true));
    let seasons = items(&r, ItemKind::Season);
    assert_eq!(seasons.len(), 1);
    assert!(eps.iter().all(|e| e.parent_id == Some(seasons[0].id)));
}

#[test]
fn abs_only_file_without_a_folder_stays_unmatched() {
    let r = scan(&["[Grp] Show - 105.mkv"]);
    assert!(items(&r, ItemKind::Episode).is_empty());
}

#[test]
fn a_number_from_the_name_is_never_a_stand_in() {
    let r = scan(&["Show/Show - S02E05 (105) - Named.mkv"]);
    assert_eq!(row(&r, "Named"), (Some(2), Some(5), Some(105), false));
}

#[test]
fn stand_in_and_real_episode_do_not_merge() {
    let r = scan(&["Show/Show - S01E05 - Real.mkv", "Show/[Grp] Show - 05.mkv"]);
    assert_eq!(items(&r, ItemKind::Episode).len(), 2);
    assert_eq!(row(&r, "Real"), (Some(1), Some(5), None, false));
    assert_eq!(row(&r, "Episode 5"), (Some(1), Some(5), Some(5), true));
}

#[test]
fn unnumbered_specials_get_no_number_that_belongs_to_another() {
    let r = scan(&[
        "Show/Show - S01E01 - Pilot.mkv",
        "Show/Show - OVA 01 - First.mkv",
        "Show/Show - OVA.mkv",
        "Show/Show - OAD.mkv",
        "Show/Show - Special 04 - Four.mkv",
    ]);
    assert_eq!(row(&r, "First"), (Some(0), Some(1), None, false));
    assert_eq!(row(&r, "Four"), (Some(0), Some(4), None, false));
    assert_eq!(row(&r, "OVA"), (Some(0), None, None, false));
    assert_eq!(row(&r, "OAD"), (Some(0), None, None, false));
    let specials: Vec<_> = items(&r, ItemKind::Season)
        .into_iter()
        .filter(|s| s.numbers.unwrap().season == Some(0))
        .collect();
    assert_eq!(specials.len(), 1);
}

#[test]
fn rescan_keeps_the_stand_in_ids() {
    let r = rig();
    let t = Tmp::new("anime-rescan");
    t.file("Show/[Grp] Show - 105.mkv", b"x");
    t.file("Show/Show - OVA.mkv", b"y");
    library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_all().remove(0).unwrap();
    let before: Vec<_> = items(&r, ItemKind::Episode)
        .into_iter()
        .map(|e| (e.id, e.content_key))
        .collect();
    r.scanner.scan_all().remove(0).unwrap();
    let after: Vec<_> = items(&r, ItemKind::Episode)
        .into_iter()
        .map(|e| (e.id, e.content_key))
        .collect();
    assert_eq!(before.len(), 2);
    for b in &before {
        assert!(after.contains(b));
    }
}

#[test]
fn mapped_stand_ins_leave_no_empty_season_behind() {
    use engine_db::Store;
    use engine_domain::{ItemRepo, LibraryRepo, NewLibrary};
    use engine_scan::{Repos, ScanConfig, Scanner};
    use std::sync::Arc;

    let store = Store::new();
    let cache = Tmp::new("anime-cache");
    let t = Tmp::new("anime-map");
    t.file("Show/[Grp] Show - 02.mkv", b"x");
    let mut cfg = ScanConfig::new(cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(store.clone())),
        Arc::new(StubProbe::default()) as Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    );
    LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            roots: vec![t.0.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    scanner.scan_all().remove(0).unwrap();
    let all = |k: ItemKind| {
        store
            .query(&engine_domain::ItemQuery {
                kinds: vec![k],
                limit: 1000,
                ..Default::default()
            })
            .unwrap()
            .items
    };
    let ep = all(ItemKind::Episode).remove(0);
    assert_eq!(store.abs_state(ep.id).unwrap(), Some(false));
    assert!(store.map_abs_episode(ep.id, 2, 1).unwrap());
    // Season 1 was made for the stand-in only: gone once the episode left it.
    let live = |k| {
        all(k)
            .into_iter()
            .filter(|i| i.missing_since.is_none())
            .count()
    };
    assert_eq!(live(ItemKind::Season), 1);
    // A changed file makes the folder scan again: still no empty Season 1, same ids.
    t.file("Show/[Grp] Show - 02.mkv", b"changed bytes");
    scanner.scan_all().remove(0).unwrap();
    assert_eq!(live(ItemKind::Season), 1);
    let again = all(ItemKind::Episode).remove(0);
    assert_eq!(again.id, ep.id);
    let n = again.numbers.unwrap();
    assert_eq!((n.season, n.episode), (Some(2), Some(1)));
    let season = all(ItemKind::Season)
        .into_iter()
        .find(|s| s.missing_since.is_none())
        .unwrap();
    assert_eq!(again.parent_id, Some(season.id));
    assert_eq!(season.numbers.unwrap().season, Some(2));
}

struct Real {
    store: engine_db::Store,
    scanner: engine_scan::Scanner,
    t: Tmp,
    _cache: Tmp,
}

impl Real {
    fn new(files: &[&str]) -> Real {
        use engine_domain::{LibraryRepo, NewLibrary};
        use engine_scan::{Repos, ScanConfig, Scanner};
        use std::sync::Arc;
        let store = engine_db::Store::new();
        let cache = Tmp::new("anime-cache");
        let t = Tmp::new("anime-real");
        for f in files {
            t.file(f, b"x");
        }
        let mut cfg = ScanConfig::new(cache.0.clone());
        cfg.stable_interval = std::time::Duration::ZERO;
        let scanner = Scanner::new(
            Repos::from_one(Arc::new(store.clone())),
            Arc::new(StubProbe::default()) as Arc<dyn engine_domain::HeaderProbe>,
            cfg,
        );
        LibraryRepo::create(
            &store,
            NewLibrary {
                name: "Shows".into(),
                kind: LibraryKind::Shows,
                roots: vec![t.0.clone()],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
        let r = Real {
            store,
            scanner,
            t,
            _cache: cache,
        };
        r.scan();
        r
    }
    fn scan(&self) {
        self.scanner.scan_all().remove(0).unwrap();
    }
    fn all(&self, k: ItemKind) -> Vec<engine_domain::ItemRow> {
        use engine_domain::ItemRepo;
        self.store
            .query(&engine_domain::ItemQuery {
                kinds: vec![k],
                limit: 1000,
                ..Default::default()
            })
            .unwrap()
            .items
    }
    fn stand_in(&self, abs: u32) -> engine_domain::ItemRow {
        self.all(ItemKind::Episode)
            .into_iter()
            .find(|e| e.numbers.unwrap().abs_episode == Some(abs))
            .unwrap()
    }
    fn live(&self, k: ItemKind) -> Vec<engine_domain::ItemRow> {
        self.all(k)
            .into_iter()
            .filter(|i| i.missing_since.is_none())
            .collect()
    }
}

#[test]
fn mapping_into_a_hidden_season_shows_it_and_its_series_again() {
    use engine_domain::ItemRepo;
    let r = Real::new(&["Show/[G] Show - 02.mkv", "Show/[G] Show - 03.mkv"]);
    let a = r.stand_in(2);
    assert!(r.store.map_abs_episode(a.id, 2, 1).unwrap());
    let s2 = r
        .live(ItemKind::Season)
        .into_iter()
        .find(|s| s.numbers.unwrap().season == Some(2))
        .unwrap();
    let series = r.live(ItemKind::Series).remove(0);
    r.store.mark_missing(&[s2.id, series.id], 5).unwrap();
    let b = r.stand_in(3);
    assert!(r.store.map_abs_episode(b.id, 2, 2).unwrap());
    let ids: Vec<_> = r.live(ItemKind::Season).iter().map(|s| s.id).collect();
    assert!(ids.contains(&s2.id));
    assert_eq!(r.live(ItemKind::Series).len(), 1);
}

#[test]
fn a_real_episode_and_a_stand_in_never_share_a_place() {
    use engine_domain::ItemRepo;
    // Real file first: the stand-in is not mapped onto it.
    let r = Real::new(&["Show/Show - S02E01 - Real.mkv", "Show/[G] Show - 02.mkv"]);
    let s = r.stand_in(2);
    assert!(!r.store.map_abs_episode(s.id, 2, 1).unwrap());
    assert_eq!(r.store.abs_state(s.id).unwrap(), Some(false));
    // Stand-in mapped first, real file arrives later: the stand-in steps back.
    let r = Real::new(&["Show/[G] Show - 02.mkv"]);
    let s = r.stand_in(2);
    assert!(r.store.map_abs_episode(s.id, 2, 1).unwrap());
    r.t.file("Show/Show - S02E01 - Real.mkv", b"y");
    r.scan();
    let at_s2e1 = r
        .live(ItemKind::Episode)
        .into_iter()
        .filter(|e| {
            let n = e.numbers.unwrap();
            (n.season, n.episode) == (Some(2), Some(1))
        })
        .count();
    assert_eq!(at_s2e1, 1);
    let s = r.stand_in(2);
    assert_eq!(r.store.abs_state(s.id).unwrap(), Some(false));
    assert_eq!(s.numbers.unwrap().season, Some(1));
}

#[test]
fn a_double_episode_holds_both_of_its_places() {
    use engine_domain::ItemRepo;
    let r = Real::new(&["Show/Show - S02E01-E02.mkv", "Show/[G] Show - 14.mkv"]);
    let s = r.stand_in(14);
    assert!(!r.store.map_abs_episode(s.id, 2, 2).unwrap());
    assert!(r.store.map_abs_episode(s.id, 2, 3).unwrap());
    let r = Real::new(&["Show/[G] Show - 14.mkv"]);
    let s = r.stand_in(14);
    assert!(r.store.map_abs_episode(s.id, 2, 2).unwrap());
    r.t.file("Show/Show - S02E01-E02.mkv", b"y");
    r.scan();
    assert_eq!(r.store.abs_state(s.id).unwrap(), Some(false));
}

#[test]
fn hidden_children_do_not_keep_a_stand_in_season_alive() {
    use engine_domain::ItemRepo;
    let r = Real::new(&["Show/Show - S01E01 - Gone.mkv", "Show/[G] Show - 02.mkv"]);
    std::fs::remove_file(r.t.0.join("Show/Show - S01E01 - Gone.mkv")).unwrap();
    r.scan();
    let s = r.stand_in(2);
    assert!(r.store.map_abs_episode(s.id, 2, 1).unwrap());
    let seasons: Vec<_> = r
        .live(ItemKind::Season)
        .iter()
        .map(|s| s.numbers.unwrap().season)
        .collect();
    assert_eq!(seasons, [Some(2)]);
}

#[test]
fn unnumbered_special_keeps_its_key_when_others_come() {
    let r = rig();
    let t = Tmp::new("anime-key");
    t.file("Show/Show - OVA.mkv", b"x");
    library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_all().remove(0).unwrap();
    let before = items(&r, ItemKind::Episode).remove(0);
    assert!(
        before.content_key.contains(":S0:"),
        "{}",
        before.content_key
    );
    assert_eq!(before.numbers.unwrap().episode, None);
    t.file("Show/Show - OVA 01 - First.mkv", b"y");
    r.scanner.scan_all().remove(0).unwrap();
    let after = items(&r, ItemKind::Episode)
        .into_iter()
        .find(|e| e.id == before.id)
        .unwrap();
    assert_eq!(after.content_key, before.content_key);
    assert_eq!(after.numbers.unwrap().episode, None);
}

#[test]
fn a_year_is_not_an_absolute_number() {
    let r = scan(&["Reihe/Reihe - 2019.mkv"]);
    assert!(items(&r, ItemKind::Episode).is_empty());
}

/// A file without any number in a season folder is an episode of that season with its name; it takes
/// no number that belongs to another one.
#[test]
fn a_file_without_a_number_in_a_season_folder_is_listed_by_its_name() {
    let r = Real::new(&[
        "Show/Season 1/Show - S01E01.mkv",
        "Show/Season 1/Show - Lost Episode.mkv",
        "Show/Season 1/Pilot 1080p.mkv",
        "Show/Specials/Show - Making of.mkv",
    ]);
    let mut all: Vec<_> = r
        .live(ItemKind::Episode)
        .into_iter()
        .map(|e| {
            let n = e.numbers.unwrap();
            (n.season.unwrap(), n.episode, e.title)
        })
        .collect();
    all.sort();
    let s = |t: &str| t.to_owned();
    assert_eq!(
        all,
        [
            (0, None, s("Making of")),
            (1, None, s("Lost Episode")),
            (1, None, s("Pilot")),
            (1, Some(1), s("Episode 1")),
        ]
    );
    assert_eq!(r.live(ItemKind::Series).len(), 1);
}

#[test]
fn only_the_whole_name_of_the_show_is_cut_off() {
    let r = Real::new(&[
        "Dark/Season 1/Darkness Falls.mkv",
        "Dark/Season 1/Dark - Lost Tape.mkv",
        "Dark/Season 1/Dark.mkv",
    ]);
    let mut all: Vec<_> = (r.live(ItemKind::Episode).into_iter())
        .map(|e| e.title)
        .collect();
    all.sort();
    assert_eq!(all, ["Dark", "Darkness Falls", "Lost Tape"]);
}

#[test]
fn adverts_and_samples_beside_episodes_stay_out() {
    let r = Real::new(&[
        "Show/Season 1/Show - S01E01.mkv",
        "Show/Season 1/RARBG.com.mp4",
        "Show/Season 1/www.site.to.mp4",
        "Show/Season 1/Downloaded from best-site.net.mp4",
        "Show/Season 1/show-sample.mkv",
        "Show/Season 1/Bonus.mkv",
        "Show/Season 1/Season 1 Recap.mkv",
        "Show/Season 1/The.Way.To.mkv",
    ]);
    let mut all: Vec<_> = (r.live(ItemKind::Episode).into_iter())
        .map(|e| (e.numbers.unwrap().episode, e.title))
        .collect();
    all.sort();
    let named: Vec<_> = all
        .iter()
        .filter(|e| e.0.is_none())
        .map(|e| e.1.as_str())
        .collect();
    assert_eq!(named, ["Bonus", "Season 1 Recap", "The Way To"]);
    assert_eq!(all.len(), 4);
}
