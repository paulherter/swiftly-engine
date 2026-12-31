//! "Recently added" follows the file date (when the file arrived), groups per series like
//! Jellyfin's `/Items/Latest`, and no list shows one title twice.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use common::*;
use engine_domain::*;

const T0: i64 = 2_000_000_000_000;
const DAY: i64 = 86_400_000;

fn lib(w: &World, name: &str, kind: LibraryKind) -> Library {
    // The scan happens after the files arrived.
    w.repos.set_now(T0 + 100 * DAY);
    LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: name.into(),
            kind,
            roots: vec![w.root.join(name)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn up(
    lib: &Library,
    kind: ItemKind,
    title: &str,
    tmdb: &str,
    parent: Option<ParentRef>,
    numbers: Option<Numbers>,
    created_ms: Option<i64>,
    folder: &str,
) -> ItemUpsert {
    let files = created_ms
        .map(|c| FileUpsert {
            dir: DirRef {
                library: lib.id,
                abs_path: lib.roots[0].join(folder),
            },
            name: format!("{title}-{tmdb}.mkv"),
            size: 10,
            mtime_ns: 5,
            created_ms: Some(c),
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 0,
            media: None,
            existing_file: None,
        })
        .into_iter()
        .collect();
    ItemUpsert {
        library: lib.id,
        kind,
        parent,
        existing: None,
        logical_key: format!("{}:{title}:{folder}", lib.name),
        content_key: format!("ck:{}:{title}:{folder}:{numbers:?}", lib.name),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2025),
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![(Provider::Tmdb, tmdb.into())],
        files,
    }
}

fn movie(w: &World, l: &Library, title: &str, tmdb: &str, folder: &str, at: i64) -> Id {
    ItemRepo::upsert_batch(
        &w.repos,
        vec![up(
            l,
            ItemKind::Movie,
            title,
            tmdb,
            None,
            None,
            Some(at),
            folder,
        )],
    )
    .unwrap()[0]
}

/// A series with one season and the given `(episode number, file date)` episodes.
fn show(w: &World, l: &Library, title: &str, tmdb: &str, eps: &[(u32, i64)]) -> Vec<Id> {
    let n = |e| {
        Some(Numbers {
            season: Some(1),
            episode: e,
            ..Numbers::default()
        })
    };
    let mut batch = vec![
        up(l, ItemKind::Series, title, tmdb, None, None, None, "s"),
        up(
            l,
            ItemKind::Season,
            "Season 1",
            tmdb,
            Some(ParentRef::InBatch(0)),
            n(None),
            None,
            "s",
        ),
    ];
    for (e, at) in eps {
        let mut u = up(
            l,
            ItemKind::Episode,
            &format!("{title} E{e}"),
            tmdb,
            Some(ParentRef::InBatch(1)),
            n(Some(*e)),
            Some(*at),
            "s",
        );
        u.provider_ids.clear();
        batch.push(u);
    }
    ItemRepo::upsert_batch(&w.repos, batch).unwrap()
}

fn names(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn movies_sort_by_file_date_not_scan_order() {
    let w = world();
    let l = lib(&w, "Films", LibraryKind::Movies);
    // Scanned in this order, but the files arrived in the order C, A, B.
    movie(&w, &l, "A", "9001", "a", T0 + DAY);
    movie(&w, &l, "B", "9002", "b", T0);
    movie(&w, &l, "C", "9003", "c", T0 + 2 * DAY);
    let t = w.login("alice").await;
    let v = w
        .send(
            get(&format!(
                "/Items?ParentId={}&Recursive=true&IncludeItemTypes=Movie&SortBy=DateCreated&SortOrder=Descending",
                l.id
            ))
            .token(&t),
        )
        .await
        .json();
    assert_eq!(names(&v["Items"]), ["C", "A", "B"]);
    let at = v["Items"][0]["DateCreated"].as_str().unwrap();
    assert!(at.starts_with("2033-05-2"), "{at}");
}

/// Swiftly Player sorts a library by `DateCreated` and means the newest; another app gets the date
/// it asks for, the one it also reads in the answer.
#[tokio::test]
async fn the_player_gets_a_series_where_its_newest_episode_puts_it() {
    let w = world();
    let l = lib(&w, "Serien", LibraryKind::Shows);
    show(&w, &l, "X", "7001", &[(1, T0), (2, T0 + 9 * DAY)]);
    show(&w, &l, "Y", "7002", &[(1, T0 + 5 * DAY)]);
    let base = format!(
        "/Items?ParentId={}&Recursive=true&IncludeItemTypes=Series&SortOrder=Descending&SortBy=",
        l.id
    );
    for (app, sort, want) in [
        ("Swiftly Player", "DateCreated", ["X", "Y"]),
        ("Swiftly Player", "DateCreated,SortName", ["X", "Y"]),
        ("Infuse", "DateCreated", ["Y", "X"]),
        ("Infuse", "DateLastContentAdded", ["X", "Y"]),
    ] {
        // The app names itself in every call.
        let by = |uri: &str| {
            let mut r = get(uri);
            r.headers[0].1 = AUTH.replace("Swiftly", app).replace("dev-1", app);
            r
        };
        let r = by("/Users/AuthenticateByName")
            .method(axum::http::Method::POST)
            .json(serde_json::json!({"Username": "alice", "Pw": "secret-pass"}));
        let r = w.send(r).await.json();
        let t = r["AccessToken"].as_str().unwrap().to_owned();
        let v = w.send(by(&format!("{base}{sort}")).token(&t)).await.json();
        assert_eq!(names(&v["Items"]), want, "{app} {sort}");
    }
}

#[tokio::test]
async fn latest_groups_per_series_ordered_by_newest_file_date() {
    let w = world();
    let l = lib(&w, "Serien", LibraryKind::Shows);
    // X was scanned first but got the newest file; Y has the newest scan but older files.
    show(&w, &l, "X", "7001", &[(1, T0 + DAY), (2, T0 + 9 * DAY)]);
    show(&w, &l, "Y", "7002", &[(1, T0 + 5 * DAY)]);
    let f = lib(&w, "Filme", LibraryKind::Movies);
    movie(&w, &f, "M", "7003", "m", T0 + 7 * DAY);
    let t = w.login("alice").await;
    let v = w
        .send(get("/Items/Latest?GroupItems=true&Limit=3").token(&t))
        .await
        .json();
    assert_eq!(names(&v), ["X", "M", "Y"]);
}

/// The newest episode is locked by its own rating: the rows show the newest one the person may see,
/// and the series stays.
#[tokio::test]
async fn latest_shows_the_newest_episode_a_person_may_see() {
    let w = world();
    let l = lib(&w, "Serien", LibraryKind::Shows);
    let x = show(
        &w,
        &l,
        "X",
        "7001",
        &[(1, T0 + DAY), (2, T0 + 8 * DAY), (3, T0 + 9 * DAY)],
    );
    let y = show(&w, &l, "Y", "7002", &[(1, T0 + 5 * DAY)]);
    let z = show(&w, &l, "Z", "7003", &[(1, T0 + 7 * DAY)]);
    for id in [x[0], y[0], z[0]] {
        w.repos.set_official_rating(id, Some("PG")).unwrap();
    }
    for id in [x[3], x[4], z[2]] {
        w.repos.set_official_rating(id, Some("R")).unwrap();
    }
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "carol".into(),
            password_hash: Some(engine_auth::hash_password("secret-pass").unwrap()),
            policy: Policy {
                parental_rating: Some("PG".into()),
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    let ask = |name: &'static str, group: bool| {
        let (w, l) = (&w, l.id);
        async move {
            let t = w.login(name).await;
            let uri = format!("/Items/Latest?ParentId={l}&GroupItems={group}&Limit=10");
            names(&w.send(get(&uri).token(&t)).await.json())
        }
    };
    let all = ["X E3", "X E2", "Z E1", "Y E1", "X E1"];
    assert_eq!(ask("alice", false).await, all);
    assert_eq!(ask("carol", false).await, ["Y E1", "X E1"]);
    assert_eq!(ask("alice", true).await, ["X", "Z", "Y"]);
    // X has one episode left for her, Z none.
    let grouped = ask("carol", true).await;
    assert_eq!(grouped.len(), 2, "{grouped:?}");
    assert!(
        grouped[0].starts_with('Y') && grouped[1].starts_with('X'),
        "{grouped:?}"
    );
}

#[tokio::test]
async fn latest_lists_a_series_that_lives_in_two_libraries_once() {
    let w = world();
    let tv = lib(&w, "TV", LibraryKind::Shows);
    let test = lib(&w, "Test", LibraryKind::Shows);
    show(
        &w,
        &tv,
        "Adults",
        "260458",
        &[(1, T0 + DAY), (2, T0 + 2 * DAY)],
    );
    show(
        &w,
        &test,
        "Adults",
        "260458",
        &[(1, T0 + 3 * DAY), (2, T0 + 4 * DAY)],
    );
    let t = w.login("alice").await;
    let v = w
        .send(get("/Items/Latest?GroupItems=true&Limit=10").token(&t))
        .await
        .json();
    assert_eq!(names(&v).iter().filter(|n| *n == "Adults").count(), 1);
    // The player asks for plain episodes: the same episode of the two copies shows once.
    let v = w
        .send(
            get("/Items?Recursive=true&IncludeItemTypes=Episode&SortBy=DateCreated&SortOrder=Descending&Limit=50")
                .token(&t),
        )
        .await
        .json();
    let adults: Vec<_> = names(&v["Items"])
        .into_iter()
        .filter(|n| n.starts_with("Adults"))
        .collect();
    assert_eq!(adults, ["Adults E2", "Adults E1"], "{adults:?}");
    assert_eq!(
        v["Items"].as_array().unwrap().len() as u64,
        v["TotalRecordCount"].as_u64().unwrap()
    );
}

#[tokio::test]
async fn a_genre_row_shows_a_title_once_when_it_has_two_folders_or_libraries() {
    let w = world();
    let a = lib(&w, "Movies2", LibraryKind::Movies);
    let b = lib(&w, "Test2", LibraryKind::Movies);
    let ids = [
        movie(&w, &a, "Toy Story 5", "5555", "one", T0),
        movie(&w, &a, "Toy Story 5", "5555", "two", T0 + DAY),
        movie(&w, &b, "Toy Story 5", "5555", "three", T0 + 2 * DAY),
        movie(&w, &b, "Exit 8", "8888", "x", T0 + DAY),
        movie(&w, &b, "Exit 8", "8888", "y", T0),
        movie(&w, &b, "Other", "1212", "o", T0),
    ];
    for id in ids {
        w.repos.set_genres(id, &["Abenteuer"]);
    }
    let t = w.login("alice").await;
    for extra in ["", &format!("&ParentId={}", b.id)] {
        let v = w
            .send(
                get(&format!(
                    "/Items?Recursive=true&Genres=Abenteuer&IncludeItemTypes=Movie,Series&SortBy=SortName{extra}"
                ))
                .token(&t),
            )
            .await
            .json();
        let n = names(&v["Items"]);
        let mut dedup = n.clone();
        dedup.dedup();
        assert_eq!(n, dedup, "{n:?}");
        assert_eq!(v["TotalRecordCount"].as_u64().unwrap(), n.len() as u64);
    }
    // Second page of a deduplicated list: no gap, no repeat.
    let p1 = w
        .send(get("/Items?Recursive=true&Genres=Abenteuer&IncludeItemTypes=Movie&SortBy=SortName&Limit=1").token(&t))
        .await
        .json();
    let p2 = w
        .send(get("/Items?Recursive=true&Genres=Abenteuer&IncludeItemTypes=Movie&SortBy=SortName&Limit=1&StartIndex=1").token(&t))
        .await
        .json();
    assert_eq!(names(&p1["Items"]), ["Exit 8"]);
    assert_eq!(names(&p2["Items"]), ["Other"]);
}

#[tokio::test]
async fn a_series_is_as_old_as_its_first_episode_file() {
    let w = world();
    let l = lib(&w, "Serien2", LibraryKind::Shows);
    let ids = show(&w, &l, "Z", "6001", &[(1, T0 + 3 * DAY), (2, T0 + DAY)]);
    let row = |i: Id| ItemRepo::by_id(&w.repos, i).unwrap().unwrap().added_at;
    assert_eq!(row(ids[0]), T0 + DAY, "series");
    assert_eq!(row(ids[1]), T0 + DAY, "season");
    assert_eq!(row(ids[2]), T0 + 3 * DAY, "episode 1");
    assert_eq!(row(ids[3]), T0 + DAY, "episode 2");
}
