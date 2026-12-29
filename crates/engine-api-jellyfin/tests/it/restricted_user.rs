//! S12: a person with limited library access, and a person with a parental-rating limit, never
//! see a hidden item through ANY route that returns items: not in lists, counts, search, filters,
//! latest, resume, next-up, similar, nor by asking for its id. The table is the contract; add a
//! new items-returning route here when it is built.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, get, world};
use engine_domain::{Id, ItemRepo, Policy, UserItemData, UserItemDataRepo, UserRepo};

/// Lists: whatever they answer, the hidden ids must not appear in the body.
const LISTS: &[&str] = &[
    "/Items?userId={user}&Recursive=true",
    "/Items?userId={user}&Recursive=true&SortBy=Random&Limit=50",
    "/Items?userId={user}&Recursive=true&IncludeItemTypes=Movie",
    "/Items?userId={user}&Recursive=true&IncludeItemTypes=Series,Season,Episode",
    "/Items?userId={user}&Ids={hidden}",
    "/Items?userId={user}&ParentId={private}",
    "/Items?userId={user}&ParentId={series}&Recursive=true",
    "/Items?userId={user}&ParentId={season}",
    "/Items?userId={user}&Recursive=true&searchTerm=secret",
    "/Items?userId={user}&Recursive=true&searchTerm=pilot",
    "/Items?userId={user}&Recursive=true&Filters=IsFavorite",
    "/Items?userId={user}&Recursive=true&Filters=IsResumable",
    "/Items?userId={user}&Recursive=true&Filters=IsPlayed",
    "/Items?userId={user}&Recursive=true&IsFavorite=true",
    "/Items?userId={user}&Recursive=true&Years=2020&Genres=Drama",
    "/Items?userId={user}&Recursive=true&ExcludeItemIds={movie}",
    "/Items?userId={user}&Recursive=true&SortBy=DateCreated,PlayCount&SortOrder=Descending",
    "/Users/{user}/Items?Recursive=true",
    "/Users/{user}/Items?Ids={hidden}",
    "/Items/Latest?userId={user}",
    "/Items/Latest?userId={user}&ParentId={private}",
    "/Users/{user}/Items/Latest",
    "/UserItems/Resume?userId={user}",
    "/Users/{user}/Items/Resume",
    "/Shows/NextUp?userId={user}",
    "/Shows/NextUp?userId={user}&SeriesId={series}",
    "/Shows/Upcoming?userId={user}",
    "/Shows/{series}/Seasons?userId={user}",
    "/Shows/{series}/Episodes?userId={user}",
    "/Shows/{series}/Episodes?userId={user}&seasonId={season}",
    "/Items/Suggestions?userId={user}",
    "/Search/Hints?userId={user}&searchTerm=secret",
    "/Search/Hints?userId={user}&searchTerm=pilot",
    "/Search/Hints?userId={user}&searchTerm=s",
    "/Persons?userId={user}",
    "/Studios?userId={user}",
    "/Genres?userId={user}",
    "/Years?userId={user}",
    "/Items/Counts?userId={user}",
    "/Items/Filters?userId={user}&Recursive=true",
    "/Items/Filters2?userId={user}&Recursive=true",
    "/UserViews?userId={user}",
    "/Users/{user}/Views",
    "/Items/{movie}/Similar?userId={user}",
    "/Artists/{movie}/Similar?userId={user}",
    "/Albums/{movie}/Similar?userId={user}",
    "/Artists?userId={user}",
    "/MusicGenres?userId={user}",
    "/Sessions",
    "/Devices",
];

/// Details: (HLS playlists need a transcoder; tests/hls.rs covers their hidden-item 404.) Asking for the hidden item by id answers 404, whatever the route.
const DETAILS: &[(&str, &str)] = &[
    ("GET", "/Items/{hidden}?userId={user}"),
    ("GET", "/Users/{user}/Items/{hidden}"),
    ("GET", "/Items/{hidden}/Similar?userId={user}"),
    ("GET", "/Artists/{hidden}/Similar?userId={user}"),
    ("GET", "/Albums/{hidden}/Similar?userId={user}"),
    ("GET", "/Items/{hidden}/Ancestors"),
    ("GET", "/Items/{hidden}/LocalTrailers"),
    ("GET", "/Items/{hidden}/SpecialFeatures"),
    ("GET", "/Items/{hidden}/Intros"),
    ("GET", "/Items/{hidden}/AdditionalParts"),
    ("GET", "/Items/{hidden}/ThemeSongs"),
    ("GET", "/Items/{hidden}/PlaybackInfo?userId={user}"),
    ("POST", "/Items/{hidden}/PlaybackInfo?userId={user}"),
    ("GET", "/Items/{hidden}/Images/Primary"),
    ("GET", "/Videos/{hidden}/stream?static=true"),
    ("GET", "/Videos/{hidden}/Trickplay/320/0.jpg"),
    ("GET", "/MediaSegments/{hidden}"),
    ("POST", "/UserFavoriteItems/{hidden}"),
    ("POST", "/UserPlayedItems/{hidden}"),
];

struct Person {
    name: &'static str,
}

fn fill(w: &World, t: &str, hidden: Id) -> String {
    t.replace("{user}", &w.alice.to_string())
        .replace("{hidden}", &hidden.to_string())
        .replace("{movie}", &w.movie.to_string())
        .replace("{series}", &w.series.to_string())
        .replace("{season}", &w.season1.to_string())
        .replace("{private}", &w.lib_private.to_string())
}

async fn check(w: &World, who: &Person, uid: Id) {
    let tok = w.login(who.name).await;
    // every hidden item of this person; the user id in the path is the person's own
    let hidden_all = [w.secret_movie, w.series, w.season1, w.ep1, w.ep2];
    let hidden_strs: Vec<String> = hidden_all.iter().map(Id::to_string).collect();
    let me = uid.to_string();
    let mut problems: Vec<String> = Vec::new();
    for tpl in LISTS {
        let path = fill(w, tpl, w.secret_movie).replace(&w.alice.to_string(), &me);
        // `{series}`, `{season}` and `{private}` in the path are hidden ids as well: asking by
        // them must be an empty answer or 404, never their children.
        let r = w.send(get(&path).token(&tok)).await;
        let body = String::from_utf8_lossy(&r.body).to_string();
        if r.status.is_server_error() {
            problems.push(format!("{}: GET {tpl} -> {}", who.name, r.status));
        }
        for h in &hidden_strs {
            if body.contains(h.as_str()) {
                problems.push(format!("{}: GET {tpl} leaks {h}", who.name));
            }
        }
        for title in ["\"Secret\"", "\"Pilot\"", "\"Second\""] {
            if body.contains(title) {
                problems.push(format!("{}: GET {tpl} leaks title {title}", who.name));
            }
        }
    }
    for h in hidden_all {
        for (method, tpl) in DETAILS {
            let path = fill(w, tpl, h).replace(&w.alice.to_string(), &me);
            let r = w
                .send(
                    get(&path)
                        .method(Method::from_bytes(method.as_bytes()).unwrap())
                        .token(&tok)
                        .json(serde_json::json!({"UserId": me, "DeviceProfile": {"Name": "x"}})),
                )
                .await;
            if r.status != StatusCode::NOT_FOUND {
                problems.push(format!(
                    "{}: {method} {tpl} (hidden {h}) -> {}",
                    who.name, r.status
                ));
            }
        }
    }
    assert!(problems.is_empty(), "S12:\n{}", problems.join("\n"));
}

fn seed(w: &World, uid: Id) {
    // the person has favourites, progress and played flags on the hidden items (it was allowed
    // earlier, then the limit came): the lists that read user data must still not show them
    for key in [
        "movie:2",
        "series:1",
        "series:1:s1",
        "series:1:s1e1",
        "series:1:s1e2",
    ] {
        let mut d = UserItemData::new(uid, key, 1);
        d.is_favorite = true;
        d.played = key.ends_with("e1");
        d.position_ms = 5_000;
        d.play_count = 1;
        d.last_played_at = Some(1_700_000_000_000);
        UserItemDataRepo::set(&w.repos, d).unwrap();
    }
}

#[tokio::test]
async fn limited_library_access_never_reaches_hidden_items() {
    let w = world();
    // bob may see only the Movies library
    let bob = w.bob;
    seed(&w, bob);
    // control: the table can fail. An unrestricted person does see the hidden items.
    let t = w.login("alice").await;
    let r = w.send(get("/Items?Recursive=true").token(&t)).await;
    let body = String::from_utf8_lossy(&r.body).to_string();
    assert!(body.contains(&w.secret_movie.to_string()) && body.contains(&w.ep1.to_string()));
    check(&w, &Person { name: "bob" }, bob).await;
}

/// A person "carol" with `policy`; she has favourites and progress on every hidden item.
fn carol(w: &World, policy: Policy) -> Id {
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    let carol = UserRepo::create(
        &w.repos,
        engine_domain::NewUser {
            name: "carol".into(),
            password_hash: Some(pw),
            policy,
            now: 1,
        },
    )
    .unwrap();
    seed(w, carol.id);
    carol.id
}

/// The movie she may see stays visible; the table finds nothing of the hidden ones.
async fn run(w: &World, uid: Id) {
    let tok = w.login("carol").await;
    let r = w
        .send(get(&format!("/Items/{}?userId={uid}", w.movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    check(w, &Person { name: "carol" }, uid).await;
}

#[tokio::test]
async fn parental_rating_limit_never_reaches_hidden_items() {
    let w = world();
    let r = &w.repos;
    r.set_official_rating(w.movie, Some("PG")).unwrap();
    for id in [w.secret_movie, w.series, w.season1, w.ep1, w.ep2] {
        r.set_official_rating(id, Some("R")).unwrap();
    }
    let uid = carol(
        &w,
        Policy {
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
    );
    run(&w, uid).await;
    let _ = ItemRepo::by_id(&w.repos, w.movie);
}

#[tokio::test]
async fn an_age_limit_alone_hides_unrated_titles() {
    // Children with an age limit never see a title without an age rating, with no
    // `block_unrated_items` set.
    let w = world();
    w.repos.set_official_rating(w.movie, Some("PG")).unwrap();
    let uid = carol(
        &w,
        Policy {
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
    );
    run(&w, uid).await;
}

#[tokio::test]
async fn unrated_kinds_never_reach_hidden_items() {
    let w = world();
    w.repos.set_official_rating(w.movie, Some("PG")).unwrap();
    let uid = carol(
        &w,
        Policy {
            block_unrated_items: vec![
                engine_domain::UnratedItem::Movie,
                engine_domain::UnratedItem::Series,
            ],
            ..Policy::default()
        },
    );
    run(&w, uid).await;
}

#[tokio::test]
async fn blocked_tags_never_reach_hidden_items() {
    let w = world();
    w.repos.set_tags(w.secret_movie, &["Adult"]);
    w.repos.set_tags(w.series, &["adult"]);
    let uid = carol(
        &w,
        Policy {
            blocked_tags: vec!["ADULT".into()],
            ..Policy::default()
        },
    );
    run(&w, uid).await;
}

#[tokio::test]
async fn allowed_tags_never_reach_hidden_items() {
    let w = world();
    w.repos.set_tags(w.movie, &["Family"]);
    let uid = carol(
        &w,
        Policy {
            allowed_tags: vec!["family".into()],
            ..Policy::default()
        },
    );
    run(&w, uid).await;
}

#[tokio::test]
async fn live_tv_right_closes_the_live_routes() {
    let w = world();
    let uid = carol(
        &w,
        Policy {
            enable_live_tv_access: false,
            ..Policy::default()
        },
    );
    let tok = w.login("carol").await;
    for path in [
        "/LiveTv/Info",
        "/LiveTv/Channels",
        "/LiveTv/Programs",
        "/LiveTv/Recordings",
    ] {
        let r = w.send(get(path).token(&tok)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    // the rest of the server answers, and her user shows the right as off
    assert_eq!(
        w.send(get("/Items?Recursive=true").token(&tok))
            .await
            .status,
        StatusCode::OK
    );
    let me = w
        .send(get(&format!("/Users/{uid}")).token(&tok))
        .await
        .json();
    assert_eq!(me["Policy"]["EnableLiveTvAccess"], false);
    let alice = w.login("alice").await;
    assert_ne!(
        w.send(get("/LiveTv/Info").token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
}
