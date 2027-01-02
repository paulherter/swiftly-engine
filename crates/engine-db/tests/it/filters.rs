//! Every finer filter and sort of a listing on the real store and on the fake one: both must give
//! the same titles, because the API tests judge the fake.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;
use real_testkit::FakeRepos;

/// The same small library in one store; the ids in the order of `NAMES`.
const NAMES: [&str; 9] = [
    "Ärger", "Boot", "Show", "Season 2", "Ep 1", "Ep 2", "Band", "Disc", "Song",
];

fn fill<R>(r: &R, user: Id) -> (Id, Vec<Id>)
where
    R: LibraryRepo + DirRepo + ItemRepo + FileRepo + UserItemDataRepo,
{
    let lib = LibraryRepo::create(
        r,
        NewLibrary {
            name: "A".into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from("/a")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let dir = DirRef {
        library: lib,
        abs_path: PathBuf::from("/a"),
    };
    DirRepo::upsert(r, &dir, None, 0, 0, 0, 1).unwrap();
    let stream = |idx, kind, size: Option<(u32, u32)>| StreamRow {
        idx,
        kind: Some(kind),
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
        ..StreamRow::default()
    };
    let media = |size: (u32, u32), sub: bool| {
        let mut streams = vec![stream(0, StreamKind::Video, Some(size))];
        if sub {
            streams.push(stream(1, StreamKind::Subtitle, None));
        }
        // Files name a language in every spelling.
        if let Some(code) = [(1200, "eng"), (3800, "Ger")].iter().find(|l| size.0 < l.0) {
            streams.push(StreamRow {
                language: Some(code.1.into()),
                ..stream(2, StreamKind::Audio, None)
            });
        }
        Tier1Info {
            container: "mkv".into(),
            duration_ms: Some(i64::from(size.1)),
            bitrate: None,
            streams,
            tags: None,
        }
    };
    let nums = |season, episode| {
        Some(Numbers {
            season,
            episode,
            ..Numbers::default()
        })
    };
    type Row = (ItemKind, Option<usize>, Option<Numbers>, Option<Tier1Info>);
    let rows: [Row; 9] = [
        (ItemKind::Movie, None, None, Some(media((3840, 1600), true))),
        (
            ItemKind::Movie,
            None,
            None,
            Some(media((1920, 1080), false)),
        ),
        (ItemKind::Series, None, None, None),
        (ItemKind::Season, Some(2), nums(Some(2), None), None),
        (
            ItemKind::Episode,
            Some(3),
            nums(Some(2), Some(1)),
            Some(media((720, 576), false)),
        ),
        (ItemKind::Episode, Some(3), nums(Some(2), Some(2)), None),
        (ItemKind::Artist, None, None, None),
        (ItemKind::Album, Some(6), None, None),
        (ItemKind::Track, Some(7), nums(Some(1), Some(2)), None),
    ];
    let batch = rows
        .into_iter()
        .zip(NAMES)
        .map(|((kind, parent, numbers, media), title)| ItemUpsert {
            library: lib,
            kind,
            parent: parent.map(ParentRef::InBatch),
            existing: None,
            logical_key: title.into(),
            content_key: title.into(),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: Some(if title == "Boot" { 1999 } else { 2001 }),
            premiere_at: (title == "Boot").then_some(500),
            numbers,
            confidence: Confidence::Strict,
            provider_ids: (title == "Boot")
                .then(|| (Provider::Tmdb, "603".to_owned()))
                .into_iter()
                .collect(),
            files: media
                .into_iter()
                .map(|m| FileUpsert {
                    dir: dir.clone(),
                    name: format!("{title}.mkv"),
                    size: 1,
                    mtime_ns: 1,
                    created_ms: None,
                    inode: None,
                    kind: FileKind::Video,
                    part_no: None,
                    version_label: None,
                    probe_tier: 1,
                    media: Some(m),
                    existing_file: None,
                })
                .collect(),
        })
        .collect();
    let ids = r.upsert_batch(batch).unwrap();
    let mut liked = UserItemData::new(user, "Boot", 1);
    (liked.rating, liked.played) = (Some(6.5), true);
    (liked.position_ms, liked.last_played_at) = (5, Some(100));
    UserItemDataRepo::set(r, liked).unwrap();
    let mut disliked = UserItemData::new(user, "Ärger", 1);
    (disliked.rating, disliked.position_ms) = (Some(6.0), 5);
    UserItemDataRepo::set(r, disliked).unwrap();
    (lib, ids)
}

fn user<R: UserRepo>(r: &R) -> Id {
    UserRepo::create(
        r,
        NewUser {
            name: "u".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
    .id
}

#[test]
fn the_real_store_and_the_fake_filter_and_sort_alike() {
    let dir = tempfile::tempdir().unwrap();
    let real = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    real.nothing_unread();
    let fake = FakeRepos::new();
    let (ru, fu) = (user(&real), user(&fake));
    let (_, rids) = fill(&real, ru);
    let (_, fids) = fill(&fake, fu);
    // "Ärger" gets a rating, a tag and scores, as the metadata job writes them.
    let blob = rids[0].as_bytes().to_vec();
    real.db()
        .write_blocking(move |tx| {
            for sql in [
                "UPDATE item SET official_rating = 'PG', community_rating = 7.5, critic_rating = 80 WHERE id = ?1",
                "INSERT INTO item_value (item_id, kind, value) VALUES (?1, 'tag', 'Größe')",
                "INSERT INTO item_value (item_id, kind, value) SELECT id, 'status', 'Ended' FROM item WHERE title = 'Show' AND ?1 = ?1",
            ] {
                tx.conn()
                    .execute(sql, [blob.clone()])
                    .map_err(engine_db::sql::map_sql)?;
            }
            Ok(())
        })
        .unwrap();
    fake.edit_item(fids[0], |i| {
        i.official_rating = Some("PG".into());
        (i.community_rating, i.critic_rating) = (Some(7.5), Some(80));
    })
    .unwrap();
    fake.set_tags(fids[0], &["Größe"]);
    fake.set_series_status(fids[2], SeriesStatus::Ended);

    type Change = Box<dyn Fn(&mut ItemQuery, &[Id])>;
    let filter =
        |f: fn(&mut ItemFilter, &[Id])| -> Change { Box::new(move |q, ids| f(&mut q.filter, ids)) };
    let sort = |f: SortField| -> Change {
        Box::new(move |q, _| {
            q.sort = vec![
                (f, SortOrder::Descending),
                (SortField::SortName, SortOrder::Ascending),
            ];
        })
    };
    let cases: Vec<(&str, Change, &[&str])> = vec![
        (
            "exclude ids",
            filter(|f, i| f.exclude_ids = i[1..].to_vec()),
            &["Ärger"],
        ),
        (
            "number at a provider",
            filter(|f, _| {
                f.provider_ids = vec![
                    (Provider::Imdb, "603".into()),
                    (Provider::Tmdb, "603".into()),
                ];
            }),
            &["Boot"],
        ),
        (
            "number at another provider",
            filter(|f, _| f.provider_ids = vec![(Provider::Imdb, "603".into())]),
            &[],
        ),
        (
            "among",
            filter(|f, i| {
                let gone = (0..1_100u128).map(|n| Id::from_bytes(n.to_be_bytes()));
                f.among = Some([i[1], i[8]].into_iter().chain(gone).collect());
            }),
            &["Boot", "Song"],
        ),
        ("among nothing", filter(|f, _| f.among = Some(vec![])), &[]),
        (
            "below",
            filter(|f, i| f.below = vec![vec![i[6], i[3]]]),
            &["Disc", "Ep 1", "Ep 2", "Song"],
        ),
        (
            "below both",
            filter(|f, i| f.below = vec![vec![i[6]], vec![i[7]]]),
            &["Song"],
        ),
        (
            "starts",
            filter(|f, _| f.name_starts_with = Some("Ar".into())),
            &["Ärger"],
        ),
        (
            "starts accent",
            filter(|f, _| f.name_starts_with = Some("ä".into())),
            &["Ärger"],
        ),
        (
            "from",
            filter(|f, _| f.name_from = Some("Sh".into())),
            &["Show", "Song"],
        ),
        (
            "before",
            filter(|f, _| f.name_before = Some("Bo".into())),
            &["Band", "Ärger"],
        ),
        (
            "disc or season",
            filter(|f, _| f.parent_number = Some(2)),
            &["Ep 1", "Ep 2"],
        ),
        (
            "number",
            filter(|f, _| f.number = Some(2)),
            &["Ep 2", "Season 2", "Song"],
        ),
        (
            "tag",
            filter(|f, _| f.tags = vec!["GRÖßE".into()]),
            &["Ärger"],
        ),
        (
            "rating",
            filter(|f, _| f.official_ratings = vec!["PG".into()]),
            &["Ärger"],
        ),
        (
            "rated",
            filter(|f, _| f.has_official_rating = Some(true)),
            &["Ärger"],
        ),
        (
            "community",
            filter(|f, _| f.min_community_rating = Some(7.5)),
            &["Ärger"],
        ),
        (
            "critic",
            filter(|f, _| f.min_critic_rating = Some(79.5)),
            &["Ärger"],
        ),
        (
            "premiere from",
            filter(|f, _| f.premiere_from = Some(500)),
            &["Boot"],
        ),
        ("premiere to", filter(|f, _| f.premiere_to = Some(499)), &[]),
        (
            "subtitles",
            filter(|f, _| f.has_subtitles = Some(true)),
            &["Ärger"],
        ),
        (
            "sd",
            filter(|f, _| f.resolutions = vec![Resolution::Sd]),
            &["Ep 1"],
        ),
        (
            "hd",
            filter(|f, _| f.resolutions = vec![Resolution::Hd]),
            &["Boot"],
        ),
        (
            "4k",
            filter(|f, _| f.resolutions = vec![Resolution::Uhd]),
            &["Ärger"],
        ),
        (
            "no series with an episode in hd",
            Box::new(|q, _| {
                q.kinds = vec![ItemKind::Series];
                q.filter.resolutions = vec![Resolution::Hd];
            }),
            &[],
        ),
        (
            "series with an episode in sd",
            Box::new(|q, _| {
                q.kinds = vec![ItemKind::Series];
                q.filter.resolutions = vec![Resolution::Sd];
            }),
            &["Show"],
        ),
        (
            "sound",
            filter(|f, _| f.audio = vec!["de".into(), "ger".into()]),
            &["Boot"],
        ),
        (
            "sound in no file",
            filter(|f, _| f.audio = vec!["fr".into()]),
            &[],
        ),
        (
            "series with an episode in a language",
            Box::new(|q, _| {
                q.kinds = vec![ItemKind::Series];
                q.filter.audio = vec!["eng".into()];
            }),
            &["Show"],
        ),
        ("liked", filter(|f, _| f.is_liked = Some(true)), &["Boot"]),
        (
            "ended",
            filter(|f, _| f.series_status = vec![SeriesStatus::Ended]),
            &["Show"],
        ),
        (
            "still running",
            filter(|f, _| f.series_status = vec![SeriesStatus::Continuing]),
            &[],
        ),
        (
            "resumable",
            Box::new(|q, _| q.is_resumable = Some(true)),
            &["Boot", "Ärger"],
        ),
        (
            "resumable, watched lately",
            Box::new(|q, _| {
                q.is_resumable = Some(true);
                q.filter.watched_again_since = Some(101);
            }),
            &["Ärger"],
        ),
        ("by year", sort(SortField::Year), &[]),
        ("by watched", sort(SortField::DateSeen), &[]),
        ("by runtime", sort(SortField::Runtime), &[]),
        ("by critic", sort(SortField::CriticRating), &[]),
        ("by rating", sort(SortField::OfficialRating), &[]),
        ("by series", sort(SortField::SeriesName), &[]),
        ("by album", sort(SortField::Album), &[]),
        ("by artist", sort(SortField::Artist), &[]),
        ("by studio", sort(SortField::Studio), &[]),
        ("by played", sort(SortField::Played), &[]),
        ("by favourite", sort(SortField::Favorite), &[]),
        ("by folder", sort(SortField::Folder), &[]),
    ];
    for (name, change, want) in &cases {
        let run = |repo: &dyn ItemRepo, user: Id, ids: &[Id]| {
            let mut q = ItemQuery {
                user: Some(user),
                sort: vec![(SortField::SortName, SortOrder::Ascending)],
                ..ItemQuery::default()
            };
            change(&mut q, ids);
            let page = repo.query(&q).unwrap();
            assert_eq!(page.total, Some(page.items.len() as u64), "{name}");
            page.items.into_iter().map(|i| i.title).collect::<Vec<_>>()
        };
        let got = run(&real, ru, &rids);
        assert_eq!(got, run(&fake, fu, &fids), "{name}: real and fake differ");
        if name.starts_with("by ") {
            assert_eq!(got.len(), NAMES.len(), "{name}");
        } else {
            let mut sorted = got.clone();
            sorted.sort();
            assert_eq!(sorted, *want, "{name}");
        }
    }
    // A random order: the pages of one seed are the whole list, another seed is another order.
    let page = |seed, start| {
        let q = ItemQuery {
            sort: vec![(SortField::Shuffle(seed), SortOrder::Ascending)],
            limit: 3,
            start,
            ..ItemQuery::default()
        };
        let rows = ItemRepo::query(&real, &q).unwrap().items;
        rows.into_iter().map(|r| r.title).collect::<Vec<_>>()
    };
    let all = |seed| [page(seed, 0), page(seed, 3), page(seed, 6)].concat();
    let first = all(7);
    let mut sorted = first.clone();
    sorted.sort();
    let mut names = NAMES.map(str::to_owned).to_vec();
    names.sort();
    assert_eq!(sorted, names);
    assert_ne!(first, all(8));
}

fn title(library: Id, kind: ItemKind, title: &str, parent: Option<usize>) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: parent.map(ParentRef::InBatch),
        existing: None,
        logical_key: title.into(),
        content_key: title.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn shelf<R: LibraryRepo>(r: &R) -> Id {
    LibraryRepo::create(
        r,
        NewLibrary {
            name: "A".into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from("/a")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
    .id
}

fn found(r: &dyn ItemRepo, q: &ItemQuery) -> Vec<String> {
    let page = r.query(q).unwrap();
    assert_eq!(page.total, Some(page.items.len() as u64));
    page.items.into_iter().map(|i| i.title).collect()
}

/// Seven series of one season each, named after how far the person is, and a watched film.
/// Returns the episode with an age rating of its own.
fn shows<R>(r: &R, user: Id) -> Id
where
    R: LibraryRepo + ItemRepo + UserItemDataRepo,
{
    let lib = shelf(r);
    // Per episode: played, position.
    let series: [(&str, &[(bool, i64)]); 7] = [
        ("Adult", &[(true, 0), (false, 0)]),
        ("Done", &[(true, 0), (true, 0)]),
        ("Empty", &[]),
        ("Fresh", &[(false, 0)]),
        ("Gone", &[(true, 0), (false, 0)]),
        ("Half", &[(true, 0), (false, 0)]),
        ("Paused", &[(false, 5)]),
    ];
    let mut batch = vec![title(lib, ItemKind::Movie, "Film", None)];
    let mut data = vec![("Film".to_owned(), true, 0)];
    // Marks of the series and seasons themselves, taken over from another server: they say nothing.
    for own in ["Empty", "Fresh", "Half", "Half S1"] {
        data.push((own.to_owned(), true, 0));
    }
    for (name, episodes) in series {
        let at = batch.len();
        batch.push(title(lib, ItemKind::Series, name, None));
        let season = format!("{name} S1");
        batch.push(title(lib, ItemKind::Season, &season, Some(at)));
        for (n, (played, position)) in episodes.iter().enumerate() {
            let episode = format!("{name} {n}");
            batch.push(title(lib, ItemKind::Episode, &episode, Some(at + 1)));
            data.push((episode, *played, *position));
        }
    }
    let at = |t: &str| batch.iter().position(|i| i.title == t).unwrap();
    let (rated, gone) = (at("Adult 1"), at("Gone 1"));
    let ids = r.upsert_batch(batch).unwrap();
    ItemRepo::mark_missing(r, &[ids[gone]], 1).unwrap();
    for (key, played, position) in data {
        if played || position > 0 {
            let mut d = UserItemData::new(user, key, 1);
            (d.played, d.position_ms) = (played, position);
            UserItemDataRepo::set(r, d).unwrap();
        }
    }
    ids[rated]
}

#[test]
fn a_series_is_begun_or_played_as_its_episodes_are() {
    let dir = tempfile::tempdir().unwrap();
    let real = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    real.nothing_unread();
    let fake = FakeRepos::new();
    let (ru, fu) = (user(&real), user(&fake));
    let rated = shows(&real, ru).as_bytes().to_vec();
    real.db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "UPDATE item SET official_rating = 'R' WHERE id = ?1",
                    [rated],
                )
                .map_err(engine_db::sql::map_sql)?;
            Ok(())
        })
        .unwrap();
    let rated = shows(&fake, fu);
    fake.edit_item(rated, |i| i.official_rating = Some("R".into()))
        .unwrap();

    let stores: [(&str, &dyn ItemRepo, Id); 2] = [("real", &real, ru), ("fake", &fake, fu)];
    for (store, repo, user) in stores {
        let ask = |kinds: &[ItemKind], begun, played, max_age| {
            let q = ItemQuery {
                kinds: kinds.to_vec(),
                user: Some(user),
                is_resumable: begun,
                is_played: played,
                hide_missing: true,
                visibility: Visibility {
                    max_age,
                    unrated_by_list: true,
                    ..Visibility::default()
                },
                sort: vec![(SortField::SortName, SortOrder::Ascending)],
                ..ItemQuery::default()
            };
            found(repo, &q)
        };
        let series = [ItemKind::Series];
        assert_eq!(
            ask(&series, Some(true), None, None),
            ["Adult", "Half", "Paused"],
            "{store}"
        );
        assert_eq!(
            ask(&series, Some(false), None, None),
            ["Done", "Empty", "Fresh", "Gone"],
            "{store}"
        );
        assert_eq!(
            ask(&series, None, Some(true), None),
            ["Done", "Gone"],
            "{store}: a missing episode does not count"
        );
        assert_eq!(
            ask(&series, None, Some(false), None),
            ["Adult", "Fresh", "Half", "Paused"],
            "{store}"
        );
        // An episode the person may not see does not count either.
        assert_eq!(
            ask(&series, None, Some(true), Some(12)),
            ["Adult", "Done", "Gone"],
            "{store}"
        );
        assert_eq!(
            ask(&series, Some(true), None, Some(12)),
            ["Half", "Paused"],
            "{store}"
        );
        // Next to series a film still goes by its own data.
        assert_eq!(
            ask(&[ItemKind::Movie, ItemKind::Series], None, Some(true), None),
            ["Done", "Film", "Gone"],
            "{store}"
        );
        // A list that names no kind goes by the marks of films and episodes, never by those of a series or season.
        let played = ask(&[], None, Some(true), None);
        assert!(played.contains(&"Half 0".to_owned()), "{store}: {played:?}");
        for own in ["Empty", "Fresh", "Half", "Half S1"] {
            assert!(!played.contains(&own.to_owned()), "{store}: {own}");
        }
        assert!(
            ask(&[ItemKind::Season], None, Some(true), None).is_empty(),
            "{store}"
        );
        // A list that does not name series ("continue watching") gets the episode alone.
        assert_eq!(ask(&[], Some(true), None, None), ["Paused 0"], "{store}");
    }
}

#[test]
fn a_title_without_a_year_or_score_comes_last_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let real = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    real.nothing_unread();
    let fake = FakeRepos::new();
    let films = |lib: Id| -> Vec<ItemUpsert> {
        [("Blank", None), ("New", Some(2010)), ("Old", Some(1999))]
            .into_iter()
            .map(|(name, year)| ItemUpsert {
                year,
                ..title(lib, ItemKind::Movie, name, None)
            })
            .collect()
    };
    ItemRepo::upsert_batch(&real, films(shelf(&real))).unwrap();
    real.db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE item SET community_rating = year / 1000.0, critic_rating = year - 1950 \
                     WHERE year IS NOT NULL",
                    [],
                )
                .map_err(engine_db::sql::map_sql)?;
            Ok(())
        })
        .unwrap();
    let ids = ItemRepo::upsert_batch(&fake, films(shelf(&fake))).unwrap();
    for id in ids {
        fake.edit_item(id, |i| {
            i.community_rating = i.year.map(|y| f64::from(y) / 1000.0);
            i.critic_rating = i.year.map(|y| y - 1950);
        })
        .unwrap();
    }
    let stores: [(&str, &dyn ItemRepo); 2] = [("real", &real), ("fake", &fake)];
    for (store, repo) in stores {
        for field in [
            SortField::Year,
            SortField::CommunityRating,
            SortField::CriticRating,
        ] {
            let ask = |order| {
                let q = ItemQuery {
                    sort: vec![(field, order)],
                    ..ItemQuery::default()
                };
                found(repo, &q)
            };
            let up = ask(SortOrder::Ascending);
            assert_eq!(up, ["Old", "New", "Blank"], "{store} {field:?}");
            let down = ask(SortOrder::Descending);
            assert_eq!(down, ["New", "Old", "Blank"], "{store} {field:?}");
        }
    }
}

/// "Latest" puts a series where the newest episode puts it that this person may see. An episode locked
/// by its own rating or tag moves nothing for them, and no series is lost over it.
#[test]
fn a_locked_newest_episode_moves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    db.nothing_unread();
    let who = user(&db);
    let lib = shelf(&db);
    let names = ["Plain", "Rated", "Tagged", "Season", "Locked"];
    let mut batch = Vec::new();
    for name in names {
        let at = batch.len();
        batch.push(title(lib, ItemKind::Series, name, None));
        for n in 1..=2 {
            let season = batch.len();
            batch.push(title(
                lib,
                ItemKind::Season,
                &format!("{name} s{n}"),
                Some(at),
            ));
            batch.push(title(
                lib,
                ItemKind::Episode,
                &format!("{name} e{n}"),
                Some(season),
            ));
        }
    }
    let ids = ItemRepo::upsert_batch(&db, batch.clone()).unwrap();
    let id = |t: &str| {
        let at = batch.iter().position(|i| i.title == t).unwrap();
        ids[at].as_bytes().to_vec()
    };
    let mut set = vec![
        (
            "UPDATE item SET added_at = ?1 WHERE kind <> 'episode'",
            1,
            None,
        ),
        (
            "UPDATE item SET official_rating = '6' WHERE kind = 'series' AND ?1",
            1,
            None,
        ),
    ];
    // The first episodes in this order, the second ones all later and turned round.
    for (n, name) in names.iter().enumerate() {
        let n = n as i64;
        let at = "UPDATE item SET added_at = ?1 WHERE id = ?2";
        set.push((at, 100 + n, Some(id(&format!("{name} e1")))));
        set.push((at, 200 - n, Some(id(&format!("{name} e2")))));
    }
    let rate = "UPDATE item SET official_rating = '18' WHERE ?1 AND id = ?2";
    let tag = "INSERT INTO item_value(item_id, kind, value) SELECT ?2, 'tag', 'Horror' WHERE ?1";
    for (what, on) in [
        (rate, "Rated e2"),
        (tag, "Tagged e2"),
        (rate, "Season s2"),
        (rate, "Locked e1"),
        (rate, "Locked e2"),
    ] {
        set.push((what, 1, Some(id(on))));
    }
    db.db()
        .write_blocking(move |tx| {
            for (sql, n, id) in set {
                match id {
                    Some(id) => tx.conn().execute(sql, (n, id)),
                    None => tx.conn().execute(sql, [n]),
                }
                .map_err(engine_db::sql::map_sql)?;
            }
            Ok(())
        })
        .unwrap();
    let latest = |visibility| {
        let q = ItemQuery {
            user: Some(who),
            kinds: vec![ItemKind::Series],
            hide_missing: true,
            visibility,
            sort: vec![(SortField::DateLastContentAdded, SortOrder::Descending)],
            ..ItemQuery::default()
        };
        found(&db, &q)
    };
    let all = Visibility::default;
    assert_eq!(latest(all()), names, "who may see everything");
    let child = Visibility {
        max_age: Some(12),
        blocked_tags: vec!["horror".into()],
        ..all()
    };
    // Plain has its second episode, the others count their first one, Locked has none to count.
    let seen = ["Plain", "Season", "Tagged", "Rated", "Locked"];
    assert_eq!(latest(child), seen);
    let tag_only = Visibility {
        blocked_tags: vec!["horror".into()],
        ..all()
    };
    let seen = ["Plain", "Rated", "Season", "Locked", "Tagged"];
    assert_eq!(latest(tag_only), seen);
    let unrated = Visibility {
        max_age: Some(12),
        block_unrated: vec![ItemKind::Episode],
        ..all()
    };
    let seen = ["Plain", "Tagged", "Season", "Rated", "Locked"];
    assert_eq!(latest(unrated), seen);
}

/// The one count of a page is what asking for every title alone gives: over two libraries with missing episodes,
/// extras, empty seasons, albums, ratings and tags, for all the rules a person can have.
#[test]
fn the_count_of_a_page_is_the_count_of_every_title_alone() {
    let dir = tempfile::tempdir().unwrap();
    let db = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    db.nothing_unread();
    let who = user(&db);
    let mut libs = Vec::new();
    let mut roots = Vec::new();
    let mut set: Vec<(&str, &str, Vec<u8>)> = Vec::new();
    for l in 0..2 {
        let lib = shelf(&db);
        libs.push(lib);
        let mut batch = Vec::new();
        for s in 0..60 {
            let music = s % 5 == 4;
            let (top, mid, leaf) = if music {
                (ItemKind::Artist, ItemKind::Album, ItemKind::Track)
            } else {
                (ItemKind::Series, ItemKind::Season, ItemKind::Episode)
            };
            let at = batch.len();
            batch.push(title(lib, top, &format!("{l} {s}"), None));
            batch.push(title(lib, ItemKind::Extra, &format!("{l} {s} x"), Some(at)));
            for n in 0..(s % 7) {
                let of = batch.len();
                batch.push(title(lib, mid, &format!("{l} {s} {n}"), Some(at)));
                // The second season has none; the same key in both libraries is one title for the person.
                for e in 0..(if n == 1 { 0 } else { 1 + (s + n) % 4 }) {
                    let key = format!("{s} {n} {e}");
                    let under = if e == 3 && !music { at } else { of };
                    batch.push(title(lib, leaf, &key, Some(under)));
                }
            }
        }
        let ids = ItemRepo::upsert_batch(&db, batch.clone()).unwrap();
        let mut gone = Vec::new();
        for (n, (id, i)) in ids.iter().zip(&batch).enumerate() {
            // The two libraries are not alike.
            let n = n + l * 4;
            match i.kind {
                ItemKind::Series | ItemKind::Season => roots.push((*id, ItemKind::Episode)),
                ItemKind::Artist | ItemKind::Album => roots.push((*id, ItemKind::Track)),
                _ if n % 9 == 0 => gone.push(*id),
                _ => {}
            }
            let id = id.as_bytes().to_vec();
            if let Some(rating) = [Some("FSK 6"), Some("FSK 16"), Some("?"), None, None].get(n % 11)
            {
                if let Some(rating) = rating {
                    set.push((
                        "UPDATE item SET official_rating = ?1 WHERE id = ?2",
                        rating,
                        id,
                    ));
                }
            } else if n % 11 < 7 {
                let tag = if n % 2 == 0 { " Kids" } else { "horror" };
                set.push((
                    "INSERT INTO item_value(kind, value, item_id) VALUES ('tag', ?1, ?2)",
                    tag,
                    id,
                ));
            }
            // By the key: the same title is played or open in both libraries.
            if i.content_key.bytes().map(u32::from).sum::<u32>() % 3 != 0 {
                let mut d = UserItemData::new(who, i.content_key.clone(), 1);
                d.played = true;
                UserItemDataRepo::set(&db, d).unwrap();
            }
        }
        ItemRepo::mark_missing(&db, &gone, 1).unwrap();
    }
    db.db()
        .write_blocking(move |tx| {
            for (sql, value, id) in set {
                tx.conn()
                    .execute(sql, (value, id))
                    .map_err(engine_db::sql::map_sql)?;
            }
            Ok(())
        })
        .unwrap();
    let all = Visibility::default;
    let tag = |t: &str| vec![t.to_owned()];
    let rules = [
        all(),
        Visibility {
            libraries: Some(vec![libs[0]]),
            ..all()
        },
        Visibility {
            hidden_libraries: vec![libs[0]],
            ..all()
        },
        Visibility {
            max_age: Some(12),
            ..all()
        },
        Visibility {
            max_age: Some(12),
            unrated_by_list: true,
            ..all()
        },
        Visibility {
            block_unrated: vec![ItemKind::Episode],
            ..all()
        },
        Visibility {
            blocked_tags: tag("horror"),
            ..all()
        },
        Visibility {
            allowed_tags: tag("kids"),
            ..all()
        },
        Visibility {
            libraries: Some(vec![libs[1]]),
            max_age: Some(6),
            unrated_by_list: true,
            blocked_tags: tag("kids"),
            ..all()
        },
    ];
    let mut free: Option<u32> = None;
    for v in rules {
        let page = db.unplayed_counts(who, &v, &roots).unwrap();
        assert_eq!(page.len(), roots.len());
        for (root, kind) in &roots {
            let count = |is_played| {
                let q = ItemQuery {
                    parent: Some(*root),
                    recursive: true,
                    kinds: vec![*kind],
                    is_played,
                    limit: 0,
                    user: Some(who),
                    visibility: v.clone(),
                    hide_missing: true,
                    ..ItemQuery::default()
                };
                db.query(&q).unwrap().total.unwrap()
            };
            let open = count(None) - count(Some(true));
            assert_eq!(u64::from(page[root]), open, "{kind:?} {v:?}");
        }
        let sum: u32 = page.values().sum();
        // The first rule is none: every other one hides something, never all.
        assert!(
            sum > 0 && free.is_none_or(|f| sum < f),
            "{sum} of {free:?}: {v:?}"
        );
        free = free.or(Some(sum));
    }
}

/// For every file of a library all episodes of the series were read again: a show of 5,000 took 21 seconds.
#[test]
fn a_long_show_is_searched_once() {
    const EPISODES: usize = 3000;
    let dir = tempfile::tempdir().unwrap();
    let r = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = shelf(&r);
    let mut batch = vec![
        title(lib, ItemKind::Series, "Daily", None),
        title(lib, ItemKind::Season, "Daily S1", Some(0)),
    ];
    batch
        .extend((0..EPISODES).map(|n| title(lib, ItemKind::Episode, &format!("Day {n}"), Some(1))));
    r.upsert_batch(batch).unwrap();
    r.db()
        .write_blocking(|tx| {
            tx.conn()
                .execute_batch(
                    "INSERT INTO dir(id, library_id, path, seen_at) SELECT randomblob(16), id, '/a/x', 1 FROM library; \
                     INSERT INTO file(id, dir_id, name, size, mtime_ns, kind, item_id) \
                       SELECT randomblob(16), dir.id, item.title, 1, 1, 'video', item.id FROM item, dir WHERE item.kind = 'episode'; \
                     INSERT INTO media_stream(file_id, idx, kind, width, height) SELECT id, 0, 'video', 640, 480 FROM file;",
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    let mut q = ItemQuery {
        kinds: vec![ItemKind::Series],
        recursive: true,
        ..ItemQuery::default()
    };
    q.filter.resolutions = vec![Resolution::Uhd];
    let from = std::time::Instant::now();
    assert!(found(&r, &q).is_empty());
    assert!(from.elapsed().as_secs() < 2, "{:?}", from.elapsed());
}

/// A list of one kind asks the youth protection in a shorter way: it shows what the long way shows.
#[test]
fn a_list_of_one_kind_hides_what_a_list_of_all_kinds_hides() {
    let dir = tempfile::tempdir().unwrap();
    let db = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    db.nothing_unread();
    let lib = shelf(&db);
    let mut batch = Vec::new();
    for s in 0..40 {
        let (top, mid, leaf) = if s % 2 == 0 {
            (ItemKind::Artist, ItemKind::Album, ItemKind::Track)
        } else {
            (ItemKind::Series, ItemKind::Season, ItemKind::Episode)
        };
        let at = batch.len();
        batch.push(title(lib, top, &format!("{s}"), None));
        batch.push(title(lib, ItemKind::Movie, &format!("m {s}"), None));
        batch.push(title(lib, leaf, &format!("{s} loose"), Some(at)));
        for n in 0..3 {
            let of = batch.len();
            batch.push(title(lib, mid, &format!("{s} {n}"), Some(at)));
            for e in 0..3 {
                batch.push(title(lib, leaf, &format!("{s} {n} {e}"), Some(of)));
            }
        }
    }
    let ids = ItemRepo::upsert_batch(&db, batch).unwrap();
    let rows = ids.clone();
    db.db()
        .write_blocking(move |tx| {
            for (n, id) in rows.iter().enumerate() {
                let id = id.as_bytes().to_vec();
                // Ratings on every level, most titles without one.
                if let Some(r) = ["FSK 6", "FSK 18", "?", ""].get(n * 7 % 23) {
                    tx.conn()
                        .execute(
                            "UPDATE item SET official_rating = ?1 WHERE id = ?2",
                            (r, &id),
                        )
                        .map_err(engine_db::sql::map_sql)?;
                }
                if n * 5 % 31 < 2 {
                    let nfo = i64::from(n % 2 == 0);
                    tx.conn()
                        .execute(
                            "INSERT INTO item_unread(item_id, nfo, rating) VALUES (?1, ?2, ?3)",
                            (&id, nfo, 1 - nfo),
                        )
                        .map_err(engine_db::sql::map_sql)?;
                }
            }
            Ok(())
        })
        .unwrap();
    let kinds = [
        ItemKind::Artist,
        ItemKind::Album,
        ItemKind::Track,
        ItemKind::Series,
        ItemKind::Season,
        ItemKind::Episode,
        ItemKind::Movie,
    ];
    let limit = |by_list: bool, blocked: Vec<UnratedItem>| Policy {
        parental_rating: Some("FSK 12".into()),
        unrated_by_list: by_list,
        block_unrated_items: blocked,
        ..Policy::default()
    };
    for policy in [
        limit(false, vec![]),
        limit(true, vec![]),
        limit(true, vec![UnratedItem::Music, UnratedItem::Series]),
        Policy {
            block_unrated_items: vec![UnratedItem::Music, UnratedItem::Movie],
            ..Policy::default()
        },
        Policy {
            blocked_tags: vec!["horror".into()],
            ..Policy::default()
        },
    ] {
        let ask = |kinds: Vec<ItemKind>| {
            let page = ItemRepo::query(
                &db,
                &ItemQuery {
                    kinds,
                    recursive: true,
                    visibility: policy.visibility(),
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                },
            )
            .unwrap();
            assert_eq!(page.total, Some(page.items.len() as u64));
            page.items
        };
        let all = ask(Vec::new());
        assert!(!all.is_empty() && all.len() < ids.len());
        for kind in kinds {
            let mut long: Vec<_> = all
                .iter()
                .filter(|r| r.kind == kind)
                .map(|r| r.id)
                .collect();
            let mut short: Vec<_> = ask(vec![kind]).iter().map(|r| r.id).collect();
            long.sort();
            short.sort();
            assert_eq!(short, long, "{kind:?} {policy:?}");
        }
    }
    // What the rows take from above, read at once and title by title.
    let above = ItemRepo::ratings_above(&db, &ids).unwrap();
    let marks = ItemRepo::unread_marks_many(&db, &ids).unwrap();
    let known = ItemRepo::by_ids(&db, &ids).unwrap();
    for id in &ids {
        let alone = engine_domain::inherited_rating(&known[id], |p| known.get(&p).cloned());
        assert_eq!(above.get(id), alone.as_ref());
        let mut one = ItemRepo::inherited_tags(&db, *id).unwrap();
        let mut many = marks.get(id).cloned().unwrap_or_default();
        one.sort();
        many.sort();
        assert_eq!(many, one);
    }
}
