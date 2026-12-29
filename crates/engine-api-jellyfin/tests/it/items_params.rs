//! Audit of the `/Items` query parameters (COMPAT-1). Four tables:
//! HONORED: the engine filters, sorts or pages by it; each row proves the effect. The finer
//! filters have theirs in `list_filters.rs`; HONORED_ELSEWHERE only checks they are answered.
//! OUTPUT_OPTIONS: they shape the answer, not which titles are in it.
//! ACCEPTED_IGNORED: Jellyfin has it, the engine answers 200 and does not apply it; the reasons
//! are in `src/filters.rs`. A client that relies on it gets unfiltered data.
//! Studios, StudioIds and PersonIds need a metadata store; the test world has none, so their
//! effect is proven where one is wired (route_replay.rs FakeMeta, engine-meta tests).
//! Every parameter must be answered without 400/5xx, even with an odd value.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{World, get, world};

async fn items(w: &World, tok: &str, q: &str) -> (StatusCode, serde_json::Value) {
    let r = w
        .send(get(&format!("/Items?userId={}&{q}", w.alice)).token(tok))
        .await;
    (r.status, r.json())
}

fn names(v: &serde_json::Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn honored_params_have_their_effect() {
    let w = world();
    let t = w.login("alice").await;
    let all = names(&items(&w, &t, "Recursive=true").await.1);
    assert!(all.len() >= 6, "{all:?}");
    let series = w.series.to_string();
    let lib_shows = w.lib_shows.to_string();
    let lib_movies = w.lib_movies.to_string();
    type Check = Box<dyn Fn(&serde_json::Value) -> bool>;
    let cases: Vec<(String, Check)> = vec![
        ("Recursive=true&IncludeItemTypes=Movie".into(), Box::new(|v| names(v).iter().all(|n| n == "Movie" || n == "Secret") && !names(v).is_empty())),
        ("Recursive=true&IncludeItemTypes=Episode".into(), Box::new(|v| names(v) == ["Pilot", "Second"])),
        ("Recursive=true&IncludeItemTypes=Movie,Series".into(), Box::new(|v| names(v).contains(&"Show".to_owned()) && !names(v).contains(&"Pilot".to_owned()))),
        ("Recursive=true&ExcludeItemTypes=Episode,Season,Series".into(), Box::new(|v| names(v).iter().all(|n| n == "Movie" || n == "Secret"))),
        ("Recursive=true&IncludeItemTypes=Movie,Episode&ExcludeItemTypes=Episode".into(), Box::new(|v| !names(v).contains(&"Pilot".to_owned()) && !names(v).is_empty())),
        ("Recursive=true&ExcludeItemTypes=Movie,Video,Series,Season,Episode,Collection,Artist,Album,Track".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Limit=2".into(), Box::new(|v| names(v).len() == 2 && v["TotalRecordCount"].as_i64().unwrap() >= 6)),
        ("Recursive=true&Limit=2&StartIndex=1".into(), Box::new(|v| names(v).len() == 2 && v["StartIndex"] == 1)),
        ("Recursive=true&SortBy=SortName&SortOrder=Descending".into(), Box::new(|v| { let n = names(v); let mut s = n.clone(); s.sort_by_key(|x| std::cmp::Reverse(x.to_lowercase())); n == s })),
        ("Recursive=true&SortBy=SortName&SortOrder=Ascending".into(), Box::new(|v| { let n = names(v); let mut s = n.clone(); s.sort_by_key(|x| x.to_lowercase()); n == s })),
        ("Recursive=true&SearchTerm=pilot".into(), Box::new(|v| names(v) == ["Pilot"])),
        ("Recursive=true&SearchTerm=zzzz".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Years=2020".into(), Box::new(|v| !names(v).is_empty())),
        ("Recursive=true&Years=1901".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Genres=Nope".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Filters=IsFavorite".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&IsFavorite=true".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Filters=IsPlayed".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&Filters=IsResumable".into(), Box::new(|v| names(v).is_empty())),
        ("Recursive=true&IsPlayed=false".into(), Box::new(|v| !names(v).is_empty())),
        (format!("Ids={series}"), Box::new(|v| names(v) == ["Show"])),
        (format!("ParentId={series}"), Box::new(|v| names(v) == ["Season 1"])),
        (format!("ParentId={series}&Recursive=true&IncludeItemTypes=Episode"), Box::new(|v| names(v) == ["Pilot", "Second"])),
        (format!("ParentId={lib_shows}"), Box::new(|v| names(v) == ["Show"])),
        (format!("ParentId={lib_movies}&Recursive=true"), Box::new(|v| names(v) == ["Movie"])),
    ];
    let mut bad = Vec::new();
    for (q, ok) in &cases {
        let (st, v) = items(&w, &t, q).await;
        if st != StatusCode::OK || !ok(&v) {
            bad.push(format!("{q} -> {st} {:?}", names(&v)));
        }
    }
    assert!(
        bad.is_empty(),
        "params without their effect:\n{}",
        bad.join("\n")
    );
}

/// Filters whose effect is proven in `list_filters.rs`.
const HONORED_ELSEWHERE: &[&str] = &[
    "ExcludeItemIds={movie}",
    "MediaTypes=Video",
    "NameStartsWith=M",
    "NameStartsWithOrGreater=M",
    "NameLessThan=Z",
    "IsFolder=true",
    "IsMissing=false",
    "MinCommunityRating=5",
    "MinCriticRating=5",
    "OfficialRatings=PG",
    "HasOfficialRating=true",
    "Tags=x",
    "Is3D=false",
    "Is3D=true",
    "IsHD=true",
    "Is4K=false",
    "HasSubtitles=true",
    "HasThemeSong=true",
    "MinPremiereDate=2000-01-01",
    "MaxPremiereDate=2030-01-01",
    "ParentIndexNumber=1",
    "IndexNumber=1",
    "LocationTypes=FileSystem",
    "Limit=0",
    "SeriesStatus=Continuing",
    "CollapseBoxSetItems=false",
];

const OUTPUT_OPTIONS: &[&str] = &[
    "EnableTotalRecordCount=false",
    "EnableImages=false",
    "EnableUserData=false",
    "ImageTypeLimit=1",
    "EnableImageTypes=Primary,Backdrop",
    "Fields=PrimaryImageAspectRatio,BasicSyncInfo",
];

/// Accepted and without an effect, each with its reason in `src/filters.rs`.
const ACCEPTED_IGNORED: &[&str] = &[
    "VideoTypes=VideoFile",
    "ImageTypes=Primary",
    "HasTrailer=true",
    "GroupItems=false",
    "ExcludeLocationTypes=Virtual",
    "AiredDuringSeason=1",
    "AlbumArtistStartsWithOrGreater=A",
    "Containers=mkv",
    "AudioCodecs=eac3",
    "VideoCodecs=h264",
];

#[tokio::test]
async fn every_jellyfin_param_is_answered_without_an_error() {
    let w = world();
    let t = w.login("alice").await;
    let movie = w.movie.to_string();
    let mut bad = Vec::new();
    let tables = [HONORED_ELSEWHERE, OUTPUT_OPTIONS, ACCEPTED_IGNORED];
    for p in tables.iter().copied().flatten() {
        let q = String::from("Recursive=true&") + &p.replace("{movie}", &movie);
        let (st, _) = items(&w, &t, &q).await;
        if st != StatusCode::OK {
            bad.push(format!("{q} -> {st}"));
        }
    }
    // odd values must not crash or 5xx either
    for q in [
        "Limit=-1",
        "Limit=abc",
        "StartIndex=-5",
        "Years=abc",
        "Ids=nope",
        "ParentId=nope",
        "SortBy=Bogus",
        "SortOrder=Sideways",
        "IncludeItemTypes=Bogus",
        "Recursive=maybe",
        "IsPlayed=perhaps",
        "SearchTerm=%00",
        "Genres=%7C%7C%7C",
        "Fields=Nope,Nope",
    ] {
        let (st, _) = items(&w, &t, q).await;
        if st.is_server_error() {
            bad.push(format!("{q} -> {st}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
