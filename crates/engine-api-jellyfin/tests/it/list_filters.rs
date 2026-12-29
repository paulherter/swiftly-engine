//! What `/Items` filters and sorts by for the lists of Jellyfin apps: the letter bar, the filter
//! sheets, "similar artists", random rows, and lists asked for without a limit.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use engine_domain::*;
use serde_json::Value;

use crate::common::*;

fn names(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

async fn ask(w: &World, t: &str, q: &str) -> Value {
    let r = w
        .send(get(&format!("/Items?Recursive=true&{q}")).token(t))
        .await;
    assert_eq!(r.status, 200, "{q}");
    r.json()
}

fn add(w: &World, kind: ItemKind, title: &str, parent: Option<Id>) -> Id {
    let mut up = item(
        w.lib_movies,
        kind,
        title,
        &format!("{}:{title}", kind.as_str()),
        parent.map(ParentRef::Existing),
        None,
        vec![],
    );
    up.provider_ids.clear();
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap()[0]
}

const DAY: i64 = 24 * 3600 * 1000;

/// "Movie" (HD, with subtitles, no premiere date) of the common world plus two described films.
fn films() -> (World, Id, Id) {
    let w = world();
    let (a, b) = (
        add(&w, ItemKind::Movie, "Ärger", None),
        add(&w, ItemKind::Movie, "Boot", None),
    );
    w.repos
        .edit_item(a, |i| {
            (i.year, i.premiere_at) = (Some(2001), Some(11_443 * DAY)); // 2001-05-01
            (i.community_rating, i.critic_rating) = (Some(7.5), Some(80));
            i.official_rating = Some("PG".into());
        })
        .unwrap();
    w.repos
        .edit_item(b, |i| {
            (i.year, i.premiere_at) = (Some(1999), Some(12_000 * DAY)); // 2002-11-09
            (i.community_rating, i.critic_rating) = (Some(5.0), Some(40));
            i.official_rating = Some("R".into());
        })
        .unwrap();
    w.repos.set_tags(a, &["Space"]);
    w.repos.set_genres(a, &["Action, Adventure"]);
    w.repos.set_genres(b, &["Drama"]);
    (w, a, b)
}

#[tokio::test]
async fn each_filter_keeps_only_what_it_names() {
    let (w, a, b) = films();
    let t = w.login("bob").await; // sees the film library only
    UserItemDataRepo::set(&w.repos, {
        let mut d = UserItemData::new(w.bob, "movie:Boot", 1);
        d.rating = Some(8.0);
        d
    })
    .unwrap();
    let all = ["Boot", "Movie", "Ärger"];
    let mut bad = Vec::new();
    for (q, want) in [
        ("".to_owned(), &all[..]),
        ("NameStartsWith=a".into(), &["Ärger"]),
        ("NameStartsWith=Ä".into(), &["Ärger"]),
        ("NameLessThan=B".into(), &["Ärger"]),
        ("NameStartsWithOrGreater=B".into(), &["Boot", "Movie"]),
        (format!("ExcludeItemIds={a},{b},nope"), &["Movie"]),
        ("Tags=space|other".into(), &["Ärger"]),
        ("OfficialRatings=PG|PG-13".into(), &["Ärger"]),
        ("HasOfficialRating=true".into(), &["Boot", "Ärger"]),
        ("HasOfficialRating=false".into(), &["Movie"]),
        ("MinCommunityRating=7.5".into(), &["Ärger"]),
        ("MinCriticRating=41".into(), &["Ärger"]),
        ("MinPremiereDate=2001-06-01T00:00:00Z".into(), &["Boot"]),
        ("MaxPremiereDate=2001-06-01".into(), &["Ärger"]),
        ("HasSubtitles=true".into(), &["Movie"]),
        ("HasSubtitles=false".into(), &["Boot", "Ärger"]),
        ("IsHD=true".into(), &["Movie"]),
        ("Is4K=true".into(), &[]),
        ("Is4K=true&IsHD=true".into(), &["Movie"]),
        ("Filters=Likes".into(), &["Boot"]),
        ("Filters=IsFavoriteOrLikes".into(), &["Boot"]),
        ("Filters=IsFolder".into(), &[]),
        ("Filters=IsNotFolder".into(), &all),
        ("IsFolder=false&MediaTypes=Video".into(), &all),
        ("MediaTypes=Audio".into(), &[]),
        ("IsMovie=true".into(), &all),
        ("IsSeries=true".into(), &[]),
        ("IsMissing=true".into(), &[]),
        ("IsMissing=false".into(), &all),
        ("LocationTypes=Virtual".into(), &[]),
        ("LocationTypes=FileSystem,Virtual".into(), &all),
        ("Is3D=true".into(), &[]),
        ("HasThemeSong=True".into(), &[]),
        ("HasThemeVideo=True".into(), &[]),
        (
            format!("GenreIds={}", engine_api_jellyfin::dto::genre_id("Nope")),
            &[],
        ),
    ] {
        let v = ask(&w, &t, &q).await;
        let mut got = names(&v);
        got.sort();
        if got != want || v["TotalRecordCount"] != want.len() {
            bad.push(format!("{q}: {got:?} of {}", v["TotalRecordCount"]));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[tokio::test]
async fn episodes_are_found_by_season_and_number() {
    let w = world();
    let t = w.login("alice").await;
    let v = ask(
        &w,
        &t,
        "IncludeItemTypes=Episode&ParentIndexNumber=1&IndexNumber=2",
    )
    .await;
    assert_eq!(names(&v), ["Second"]);
    let v = ask(&w, &t, "IncludeItemTypes=Episode&ParentIndexNumber=2").await;
    assert!(names(&v).is_empty());
    let v = ask(&w, &t, "IncludeItemTypes=Season&IndexNumber=1").await;
    assert_eq!(names(&v), ["Season 1"]);
    let v = ask(&w, &t, &format!("AdjacentTo={}", w.ep1)).await;
    assert_eq!(names(&v).len(), 2, "itself and the next one: {v}");
}

#[tokio::test]
async fn an_unknown_item_type_gives_nothing() {
    let w = world();
    let t = w.login("alice").await;
    for q in ["IncludeItemTypes=MusicVideo", "MediaTypes=Nope"] {
        let v = ask(&w, &t, q).await;
        assert!(names(&v).is_empty(), "{q}");
        assert_eq!(v["TotalRecordCount"], 0, "{q}");
    }
    let v = w
        .send(get("/Items?IncludeItemTypes=MusicVideo").token(&t))
        .await;
    assert!(names(&v.json()).is_empty(), "also at the root");
    let v = ask(&w, &t, "IncludeItemTypes=MusicVideo,Movie").await;
    assert!(names(&v).contains(&"Movie".to_owned()));
}

#[tokio::test]
async fn a_genre_with_a_comma_is_one_genre() {
    let (w, ..) = films();
    let t = w.login("alice").await;
    let v = ask(&w, &t, "Genres=Action,%20Adventure").await;
    assert_eq!(names(&v), ["Ärger"]);
    let v = ask(&w, &t, "Genres=Action,%20Adventure%7CDrama").await;
    assert_eq!(names(&v).len(), 2);
}

#[tokio::test]
async fn two_artist_ids_give_both() {
    let w = world();
    let t = w.login("alice").await;
    let mut ids = Vec::new();
    for n in ["One", "Two", "Three"] {
        let artist = add(&w, ItemKind::Artist, n, None);
        let album = add(&w, ItemKind::Album, &format!("Album {n}"), Some(artist));
        add(&w, ItemKind::Track, &format!("Song {n}"), Some(album));
        ids.push((artist, album));
    }
    let url = format!("IncludeItemTypes=Audio&ArtistIds={},{}", ids[0].0, ids[1].0);
    assert_eq!(names(&ask(&w, &t, &url).await), ["Song One", "Song Two"]);
    let url = format!("IncludeItemTypes=Audio&AlbumIds={},{}", ids[1].1, ids[2].1);
    assert_eq!(names(&ask(&w, &t, &url).await), ["Song Three", "Song Two"]);
    // The library around them still counts.
    let url = format!("IncludeItemTypes=Audio&ArtistIds={}&ParentId=", ids[0].0);
    let here = ask(&w, &t, &format!("{url}{}", w.lib_movies)).await;
    assert_eq!(names(&here), ["Song One"]);
    let there = ask(&w, &t, &format!("{url}{}", w.lib_shows)).await;
    assert!(names(&there).is_empty());
}

#[tokio::test]
async fn lists_sort_by_what_the_app_names() {
    let (w, ..) = films();
    let t = w.login("bob").await;
    UserItemDataRepo::set(&w.repos, {
        let mut d = UserItemData::new(w.bob, "movie:Boot", 1);
        d.played = true;
        d
    })
    .unwrap();
    for (q, want) in [
        // The year, not the premiere date ("Boot" premiered later than its year says).
        ("ProductionYear", ["Boot", "Ärger", "Movie"]),
        (
            "ProductionYear&SortOrder=Descending",
            ["Movie", "Ärger", "Boot"],
        ),
        (
            "CriticRating&SortOrder=Descending",
            ["Ärger", "Boot", "Movie"],
        ),
        (
            "OfficialRating&SortOrder=Descending",
            ["Boot", "Ärger", "Movie"],
        ),
        (
            "IsPlayed,SortName&SortOrder=Descending,Ascending",
            ["Boot", "Movie", "Ärger"],
        ),
        ("IsUnplayed,SortName", ["Boot", "Movie", "Ärger"]),
    ] {
        let v = ask(&w, &t, &format!("IncludeItemTypes=Movie&SortBy={q}")).await;
        assert_eq!(names(&v), want, "{q}");
    }
    let t = w.login("alice").await;
    let q =
        "IncludeItemTypes=Series,Episode&SortBy=IsFolder,SortName&SortOrder=Descending,Ascending";
    assert_eq!(names(&ask(&w, &t, q).await), ["Show", "Pilot", "Second"]);
}

/// The list goes by the length it shows: that of the file, not the one of the metadata.
#[tokio::test]
async fn runtime_sorts_by_the_length_of_the_file() {
    let (w, a, b) = films();
    // The file of "Movie" is 100 s long.
    for (id, ms) in [(w.movie, 1), (a, 50_000), (b, 200_000)] {
        w.repos.edit_item(id, |i| i.runtime_ms = Some(ms)).unwrap();
    }
    let t = w.login("bob").await;
    let v = ask(&w, &t, "IncludeItemTypes=Movie&SortBy=Runtime").await;
    assert_eq!(names(&v), ["Ärger", "Movie", "Boot"]);
}

fn many(w: &World, n: usize) {
    let ups = (0..n)
        .map(|i| {
            let mut up = item(
                w.lib_movies,
                ItemKind::Movie,
                &format!("Film {i:04}"),
                &format!("movie:m{i}"),
                None,
                None,
                vec![],
            );
            up.provider_ids.clear();
            up
        })
        .collect();
    ItemRepo::upsert_batch(&w.repos, ups).unwrap();
}

#[tokio::test]
async fn a_list_without_limit_has_every_title() {
    let w = world();
    many(&w, 1001);
    let t = w.login("bob").await;
    for q in [
        "IncludeItemTypes=Movie",
        "ExcludeItemTypes=Movie,Series",
        "",
    ] {
        let v = ask(&w, &t, q).await;
        let want = if q.starts_with('E') { 0 } else { 1002 };
        assert_eq!(names(&v).len(), want, "{q}");
        assert_eq!(v["TotalRecordCount"], want, "{q}");
    }
    let v = ask(&w, &t, "IncludeItemTypes=Movie&StartIndex=1000").await;
    assert_eq!(names(&v).len(), 2);
    let v = ask(&w, &t, "IncludeItemTypes=Movie&Limit=0").await;
    assert!(names(&v).is_empty());
    assert_eq!(v["TotalRecordCount"], 1002);
}

#[tokio::test]
async fn random_pages_have_no_repeat_and_no_gap() {
    let w = world();
    many(&w, 1499);
    let t = w.login("bob").await;
    let q = "IncludeItemTypes=Movie&SortBy=Random&Limit=500";
    let mut seen = Vec::new();
    for start in [0, 500, 1000] {
        seen.extend(names(
            &ask(&w, &t, &format!("{q}&StartIndex={start}")).await,
        ));
    }
    assert_eq!(seen.len(), 1500);
    assert_eq!(seen.iter().collect::<BTreeSet<_>>().len(), 1500);
    let mut sorted = seen.clone();
    sorted.sort();
    assert_ne!(seen, sorted, "it is random");
    let again = names(&ask(&w, &t, q).await);
    assert_ne!(again, seen[..500], "a new visit draws a new order");
}

#[tokio::test]
async fn latest_keeps_to_the_asked_types() {
    let w = world();
    let t = w.login("alice").await;
    let latest = async |q: &str| {
        let r = w.send(get(&format!("/Items/Latest?{q}")).token(&t)).await;
        let v = r.json();
        let mut n: Vec<String> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Name"].as_str().unwrap().to_owned())
            .collect();
        n.sort();
        n
    };
    // "Secret" has the same TMDB id as "Movie" in this world: one title, shown once.
    assert_eq!(latest("").await, ["Movie", "Show"]);
    assert_eq!(latest("IncludeItemTypes=Movie").await, ["Movie"]);
    assert_eq!(latest("IncludeItemTypes=Episode").await, ["Show"]);
    assert_eq!(
        latest("IncludeItemTypes=Episode&GroupItems=false").await,
        ["Pilot", "Second"]
    );
    assert!(latest("IncludeItemTypes=MusicVideo").await.is_empty());
    let mut d = UserItemData::new(w.alice, "movie:1", 1);
    d.played = true;
    UserItemDataRepo::set(&w.repos, d).unwrap();
    assert_eq!(latest("IsPlayed=false").await, ["Secret", "Show"]);
    assert_eq!(latest("IsPlayed=true").await, ["Movie"]);
}

/// Films inside a collection stand as that collection in a list of everything, as Jellyfin does it
/// (Streamyfin's library page); a list that names its types or filters titles stays one of titles.
#[tokio::test]
async fn a_list_of_everything_folds_collections() {
    let meta = std::sync::Arc::new(engine_testkit::FakeCollections::default());
    let m = std::sync::Arc::clone(&meta);
    let w = world_with(move |c| c.with_meta(m));
    meta.attach(w.repos.clone());
    let boot = add(&w, ItemKind::Movie, "Boot", None);
    add(&w, ItemKind::Movie, "Zebra", None);
    let set = add(&w, ItemKind::Collection, "Lab Set", None);
    meta.seed(set, vec![boot, w.movie]);
    let t = w.login("bob").await;
    let here = format!("ParentId={}&", w.lib_movies);
    let folded = ["Lab Set", "Zebra"];
    let titles = ["Boot", "Movie", "Zebra"];
    for (q, want) in [
        ("SortBy=SortName", &folded[..]),
        ("MediaTypes=Video", &folded),
        ("IncludeItemTypes=Movie&CollapseBoxSetItems=true", &folded),
        ("CollapseBoxSetItems=false", &titles),
        ("IncludeItemTypes=Movie", &titles),
        ("IsFolder=false", &titles),
        ("Filters=IsUnplayed", &titles),
        ("SortBy=Runtime,SortName", &titles),
        ("ExcludeItemTypes=BoxSet", &titles),
        ("SearchTerm=boot", &["Boot"]),
    ] {
        let v = ask(&w, &t, &format!("{here}{q}")).await;
        let mut got = names(&v);
        got.sort();
        assert_eq!(got, want, "{q}");
        assert_eq!(v["TotalRecordCount"], want.len(), "{q}");
    }
    // Opening the collection still shows its films.
    let v = ask(&w, &t, &format!("ParentId={set}&SortBy=SortName")).await;
    assert_eq!(names(&v), ["Boot", "Movie"]);
}

#[tokio::test]
async fn series_are_listed_by_their_state() {
    let meta = std::sync::Arc::new(engine_testkit::FakeCollections::default());
    let m = std::sync::Arc::clone(&meta);
    let w = world_with(move |c| c.with_meta(m));
    meta.attach(w.repos.clone());
    add(&w, ItemKind::Series, "Unknown", None);
    w.repos.set_series_status(w.series, SeriesStatus::Ended);
    let t = w.login("alice").await;
    for (q, want) in [
        ("SeriesStatus=Ended", &["Show"][..]),
        ("SeriesStatus=Continuing,Ended", &["Show"]),
        ("SeriesStatus=Continuing", &[]),
        ("SeriesStatus=Nope", &[]),
    ] {
        let v = ask(&w, &t, &format!("{q}&IncludeItemTypes=Series")).await;
        assert_eq!(names(&v), want, "{q}");
    }
    let v = ask(&w, &t, "IncludeItemTypes=Series&SortBy=SortName").await;
    assert_eq!(v["Items"][0]["Status"], "Ended");
    assert!(v["Items"][1]["Status"].is_null());
    let r = w.send(get(&format!("/Items/{}", w.series)).token(&t)).await;
    assert_eq!(r.json()["Status"], "Ended");
}

/// Kodi pages without a total: it gets the length of the page, as from Jellyfin.
#[tokio::test]
async fn a_list_without_a_total_names_the_length_of_the_page() {
    let w = world();
    many(&w, 5);
    let t = w.login("bob").await;
    let q = "IncludeItemTypes=Movie&Limit=2";
    let total = |v: Value| (names(&v).len(), v["TotalRecordCount"].as_u64().unwrap());
    assert_eq!(total(ask(&w, &t, q).await), (2, 6));
    let page = format!("{q}&EnableTotalRecordCount=False");
    assert_eq!(total(ask(&w, &t, &page).await), (2, 2));
}

/// Jellyfin finds any title by the programme route; an app may open its page through it.
#[tokio::test]
async fn the_programme_route_answers_for_a_title() {
    let w = world();
    let t = w.login("bob").await;
    let r = w
        .send(get(&format!("/LiveTv/Programs/{}", w.movie)).token(&t))
        .await;
    assert_eq!(r.status, 200);
    let v = r.json();
    assert_eq!(
        (v["Name"].as_str(), v["Type"].as_str()),
        (Some("Movie"), Some("Movie"))
    );
    // What the person may not see stays unknown here too.
    for id in [w.secret_movie, Id::from_bytes([7; 16])] {
        let r = w
            .send(get(&format!("/LiveTv/Programs/{id}")).token(&t))
            .await;
        assert_eq!(r.status, 404, "{id}");
    }
}
