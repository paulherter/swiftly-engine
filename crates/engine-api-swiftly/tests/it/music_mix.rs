//! Radio and daily mixes on v1: from the person's own library only, never a hidden track,
//! never what the caller named as "played lately", and one person's habits never leak into
//! another's mixes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{get, world, world_meta};
use crate::music_api::{add_music, limit_alice};
use axum::http::StatusCode;
use engine_domain::{Id, MetaPatch, MetaRepo, PersonView, Result as DomResult, SettingRepo};
use serde_json::Value;
use std::sync::{Arc, Mutex};

fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_radio_starts_with_the_seed_repeats_nothing_and_honours_exclude() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let r = w
        .send(get(&format!("/music/radio?seed={}&limit=10", m.t1)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let all = ids(&r.json(), "tracks");
    assert_eq!(all[0], m.t1.to_string());
    let mut uniq = all.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), all.len());
    assert!(all.len() >= 4, "the library has five tracks: {all:?}");
    // The caller names what played lately: none of it comes back.
    let ex = format!("{},{}", m.t2, m.t3);
    let r = w
        .send(get(&format!("/music/radio?seed={}&exclude={ex}", m.t1)).token(&alice))
        .await;
    let more = ids(&r.json(), "tracks");
    assert!(!more.contains(&m.t2.to_string()) && !more.contains(&m.t3.to_string()));
    // An album and an artist work as seeds too; a bad id list is a 400.
    for seed in [m.first, m.artist_a] {
        let r = w
            .send(get(&format!("/music/radio?seed={seed}")).token(&alice))
            .await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(!ids(&r.json(), "tracks").is_empty());
    }
    let r = w
        .send(get(&format!("/music/radio?seed={}&exclude=zz", m.t1)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn hidden_tracks_and_seeds_never_come_out_of_a_radio_or_a_mix() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    // Mixes are made (and cached) before the limit comes: the cache must not leak the track.
    let before = w.send(get("/music/mixes").token(&alice)).await.json();
    assert!(!before["mixes"].as_array().unwrap().is_empty(), "{before}");
    limit_alice(&w, &m).await;
    let wma = m.wma.to_string();
    let r = w
        .send(get(&format!("/music/radio?seed={}&limit=50", m.t1)).token(&alice))
        .await;
    assert!(!ids(&r.json(), "tracks").contains(&wma));
    let r = w
        .send(get(&format!("/music/radio?seed={}", m.hidden)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(get(&format!("/music/radio?seed={}", m.wma)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let mixes = w.send(get("/music/mixes").token(&alice)).await.json();
    for mix in mixes["mixes"].as_array().unwrap() {
        let id = mix["id"].as_str().unwrap();
        let r = w
            .send(get(&format!("/music/mixes/{id}")).token(&alice))
            .await;
        assert!(!ids(&r.json(), "tracks").contains(&wma), "{id}");
    }
}

#[tokio::test]
async fn mixes_are_per_person_and_a_person_without_music_gets_none() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob, root) = (
        w.login("alice").await,
        w.login("bob").await,
        w.login("root").await,
    );
    // Alice loves three tracks she has not played: a "rediscover" mix of exactly those.
    let s = w.session(&alice);
    for t in [m.t1, m.t2, m.t3] {
        w.core.set_favorite(&s, t, true).unwrap();
    }
    let a = w.send(get("/music/mixes").token(&alice)).await.json();
    let re = a["mixes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["kind"] == "rediscover")
        .unwrap_or_else(|| panic!("{a}"));
    assert_eq!(re["trackCount"], 3);
    let id = re["id"].as_str().unwrap();
    let r = w
        .send(get(&format!("/music/mixes/{id}")).token(&alice))
        .await;
    let mut got = ids(&r.json(), "tracks");
    got.sort();
    let mut want = vec![m.t1.to_string(), m.t2.to_string(), m.t3.to_string()];
    want.sort();
    assert_eq!(got, want);
    // Root loved nothing: no rediscover mix, and Alice's mix id is not theirs.
    let r = w.send(get("/music/mixes").token(&root)).await.json();
    assert!(
        r["mixes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["kind"] != "rediscover")
    );
    let r = w
        .send(get(&format!("/music/mixes/{id}")).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Bob has no music library: no row, no radio.
    let b = w.send(get("/music/mixes").token(&bob)).await.json();
    assert!(b["mixes"].as_array().unwrap().is_empty());
    let r = w
        .send(get(&format!("/music/radio?seed={}", m.t1)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.send(get("/music/mixes")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// Names "Jazz" as the genre of the items put into `jazz`.
#[derive(Default)]
struct JazzMeta {
    jazz: Mutex<Vec<Id>>,
}

impl MetaRepo for JazzMeta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> DomResult<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, item: Id, kind: &str) -> DomResult<Vec<String>> {
        Ok(
            if kind == "genre" && self.jazz.lock().unwrap().contains(&item) {
                vec!["Jazz".into()]
            } else {
                vec![]
            },
        )
    }
    fn people(&self, _: Id) -> DomResult<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> DomResult<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> DomResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_library_without_genres_still_gets_artist_mixes_and_a_genre_radio_works() {
    let meta = Arc::new(JazzMeta::default());
    let w = world_meta(Arc::<JazzMeta>::clone(&meta));
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let r = w.send(get("/music/mixes").token(&alice)).await.json();
    let list = r["mixes"].as_array().unwrap();
    assert!(list.len() <= 6);
    let artist = list
        .iter()
        .find(|x| x["kind"] == "artist")
        .unwrap_or_else(|| panic!("no artist mix without genres: {r}"));
    assert_eq!(artist["artist"], "Alpha Band");
    let id = artist["id"].as_str().unwrap();
    assert!(id.starts_with("artist-"));
    let r = w
        .send(get(&format!("/music/mixes/{id}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(ids(&r.json(), "tracks").len() >= 3);

    // Genre radio: no seed needed, only that genre plays, exclude holds, unknown genre is 404.
    meta.jazz.lock().unwrap().extend([m.t1, m.t2, m.t3]);
    let r = w
        .send(get("/music/radio?genre=jazz&limit=10").token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let all = ids(&r.json(), "tracks");
    // The genre's tracks come first; the radio then goes on with the closest other music.
    let mut got = all[..3].to_vec();
    got.sort();
    let mut want = vec![m.t1.to_string(), m.t2.to_string(), m.t3.to_string()];
    want.sort();
    assert_eq!(got, want);
    let r = w
        .send(get(&format!("/music/radio?genre=Jazz&exclude={}", m.t1)).token(&alice))
        .await;
    assert!(!ids(&r.json(), "tracks").contains(&m.t1.to_string()));
    // A genre of one track: the radio starts with it and does not end there.
    meta.jazz.lock().unwrap().retain(|i| *i == m.t1);
    let r = w
        .send(get("/music/radio?genre=jazz&limit=10").token(&alice))
        .await;
    let one = ids(&r.json(), "tracks");
    assert_eq!(one[0], m.t1.to_string());
    assert!(
        one.len() > 1,
        "radio goes on after the genre's only track: {one:?}"
    );
    let uniq: std::collections::HashSet<_> = one.iter().collect();
    assert_eq!(uniq.len(), one.len());
    let r = w.send(get("/music/radio?genre=Polka").token(&alice)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get("/music/radio").token(&alice)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_genre_only_the_album_carries_reaches_its_tracks_everywhere() {
    let meta = Arc::new(JazzMeta::default());
    let w = world_meta(Arc::<JazzMeta>::clone(&meta));
    let m = add_music(&w);
    let alice = w.login("alice").await;
    // Only the album "First" is tagged; its tracks carry nothing.
    meta.jazz.lock().unwrap().push(m.first);
    w.repos.set_genres(m.first, &["Jazz"]);

    let r = w.send(get("/music/genres").token(&alice)).await;
    assert_eq!(r.json()["genres"], serde_json::json!(["Jazz"]));

    let r = w.send(get("/music/tracks?genre=Jazz").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let mut listed = ids(&r.json(), "items");
    listed.sort();
    let mut want = vec![m.t1.to_string(), m.t2.to_string(), m.t3.to_string()];
    want.sort();
    assert_eq!(listed, want);

    let r = w
        .send(get("/music/radio?genre=Jazz&limit=10").token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // The genre's tracks lead; the radio then goes on with other music.
    let mut got = ids(&r.json(), "tracks")[..3].to_vec();
    got.sort();
    assert_eq!(got, want);

    let r = w.send(get("/music/radio?genre=Polka").token(&alice)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

fn card_ids(v: &Value) -> Vec<(String, u64)> {
    v["mixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["id"].as_str().unwrap().to_owned(),
                x["trackCount"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_night_job_fills_the_cache_and_the_first_open_reads_the_same_mixes() {
    let w = world();
    add_music(&w);
    let alice = w.login("alice").await;
    assert!(w.core.music_mixes_pending());
    let (made, failed) = w.core.prepare_music_mixes();
    assert!(made >= 1 && failed == 0, "{made} {failed}");
    // Everybody has theirs now: a second pass has nothing to do and reads no library.
    assert!(!w.core.music_mixes_pending());
    assert_eq!(w.core.prepare_music_mixes(), (0, 0));
    let s = w.session(&alice);
    let keys = [
        format!("music.mixes.{}", s.user.id),
        format!("music.weekly.{}", s.user.id),
    ];
    for k in &keys {
        assert!(SettingRepo::get(&w.repos, k).unwrap().is_some(), "{k}");
    }
    let prepared = card_ids(&w.send(get("/music/mixes").token(&alice)).await.json());
    assert!(!prepared.is_empty());
    // Without the night job (cache gone) the first ask makes exactly the same mixes.
    for k in &keys {
        SettingRepo::remove(&w.repos, k).unwrap();
    }
    assert!(w.core.music_mixes_pending());
    let on_demand = card_ids(&w.send(get("/music/mixes").token(&alice)).await.json());
    assert_eq!(prepared, on_demand);
}

#[tokio::test]
async fn weekly_picks_open_like_any_mix_and_stay_with_the_person_who_has_them() {
    let w = world();
    let m = add_music(&w);
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    // Loved but never played still counts as unheard.
    let s = w.session(&alice);
    for t in [m.t1, m.t2] {
        w.core.set_favorite(&s, t, true).unwrap();
    }
    let r = w.send(get("/music/mixes").token(&alice)).await.json();
    let weekly = r["mixes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["kind"] == "weekly")
        .unwrap_or_else(|| panic!("{r}"));
    assert!(weekly["trackCount"].as_u64().unwrap() >= 4);
    let r = w.send(get("/music/mixes/weekly").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(ids(&r.json(), "tracks").len() >= 4);
    // No login, no picks; an unknown mix name is still a 404.
    assert_eq!(
        w.send(get("/music/mixes/weekly")).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = w.send(get("/music/mixes/weekly-x").token(&root)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_person_who_plays_nothing_yet_gets_weekly_picks_from_the_unheard_library() {
    let w = world();
    add_music(&w);
    let alice = w.login("alice").await;
    let r = w.send(get("/music/mixes").token(&alice)).await.json();
    let weekly = r["mixes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["kind"] == "weekly")
        .unwrap_or_else(|| panic!("{r}"));
    assert_eq!(weekly["id"], "weekly");
    let n = weekly["trackCount"].as_u64().unwrap();
    assert!(n >= 4);
    let r = w
        .send(get("/music/mixes/weekly").token(&alice))
        .await
        .json();
    assert_eq!(ids(&r, "tracks").len() as u64, n);
}
