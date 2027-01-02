//! W7: the Swiftly v1 music read routes, the play queue, the audio play plan and the "Neu
//! erschienen" row. A person without the music library sees empty lists and 404 on one item;
//! a parental rule hides albums and tracks everywhere.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::{Arc, Mutex};

use axum::Extension;
use axum::http::{Method, StatusCode};
use common::{World, file, get, world};
use engine_domain::music_requests::{
    MusicNewRelease, NEW_RELEASE_BATCH, NewReleaseCatalog, ReleasesFut,
};
use engine_domain::*;
use serde_json::{Value, json};

pub(crate) struct Music {
    pub(crate) lib: Id,
    pub(crate) artist_a: Id,
    pub(crate) artist_b: Id,
    pub(crate) first: Id,
    pub(crate) second: Id,
    pub(crate) hidden: Id,
    /// Disc 1 track 1, disc 1 track 2, disc 2 track 1 of "First".
    pub(crate) t1: Id,
    pub(crate) t2: Id,
    pub(crate) t3: Id,
    /// "Second": an ALAC file in an m4a.
    pub(crate) alac: Id,
    /// "Hidden" (rated for adults): a WMA file.
    pub(crate) wma: Id,
}

fn audio_info(container: &str, codec: &str, bitrate: i64, ms: i64) -> Tier1Info {
    Tier1Info {
        container: container.into(),
        duration_ms: Some(ms),
        bitrate: Some(bitrate),
        streams: vec![StreamRow {
            idx: 0,
            kind: Some(StreamKind::Audio),
            codec: Some(codec.into()),
            channels: Some(2),
            sample_rate: Some(44_100),
            is_default: true,
            ..StreamRow::default()
        }],
        tags: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn node(
    lib: Id,
    kind: ItemKind,
    title: &str,
    parent: Option<ParentRef>,
    year: Option<i32>,
    numbers: Option<Numbers>,
    ids: Vec<(Provider, String)>,
    files: Vec<FileUpsert>,
) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("music:{kind:?}:{title}"),
        content_key: format!("music:{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year,
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: ids,
        files,
    }
}

pub(crate) fn add_music(w: &World) -> Music {
    let dir_path = w.root.join("music");
    std::fs::create_dir_all(&dir_path).unwrap();
    for n in ["a.mp3", "b.mp3", "c.flac", "d.m4a", "e.wma"] {
        std::fs::write(dir_path.join(n), common::bytes_of(2000)).unwrap();
    }
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![dir_path.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let dir = DirRef {
        library: lib.id,
        abs_path: dir_path,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let f = |name: &str, info: Tier1Info| {
        let mut up = file(&dir, name, 2000);
        up.kind = FileKind::Audio;
        up.media = Some(info);
        up
    };
    let n = |disc, no| {
        Some(Numbers {
            season: Some(disc),
            episode: Some(no),
            ..Numbers::default()
        })
    };
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            node(
                lib.id,
                ItemKind::Artist,
                "Alpha Band",
                None,
                None,
                None,
                vec![(
                    Provider::MusicBrainzArtist,
                    "11111111-1111-1111-1111-111111111111".into(),
                )],
                vec![],
            ),
            node(
                lib.id,
                ItemKind::Album,
                "First",
                Some(ParentRef::InBatch(0)),
                Some(2001),
                None,
                vec![(
                    Provider::MusicBrainzReleaseGroup,
                    "aaaaaaaa-1111-1111-1111-111111111111".into(),
                )],
                vec![],
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Opener",
                Some(ParentRef::InBatch(1)),
                None,
                n(1, 1),
                vec![],
                vec![f("a.mp3", audio_info("mp3", "mp3", 320_000, 200_000))],
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Second Song",
                Some(ParentRef::InBatch(1)),
                None,
                n(1, 2),
                vec![],
                vec![f("b.mp3", audio_info("mp3", "mp3", 128_000, 100_000))],
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Disc Two",
                Some(ParentRef::InBatch(1)),
                None,
                n(2, 1),
                vec![],
                vec![f("c.flac", audio_info("flac", "flac", 900_000, 50_000))],
            ),
            node(
                lib.id,
                ItemKind::Album,
                "Second",
                Some(ParentRef::InBatch(0)),
                Some(2019),
                None,
                vec![],
                vec![],
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Lossless Apple",
                Some(ParentRef::InBatch(5)),
                None,
                n(1, 1),
                vec![],
                vec![f(
                    "d.m4a",
                    audio_info("mov,mp4,m4a,3gp,3g2,mj2", "alac", 700_000, 30_000),
                )],
            ),
            node(
                lib.id,
                ItemKind::Artist,
                "Beta Choir",
                None,
                None,
                None,
                vec![],
                vec![],
            ),
            node(
                lib.id,
                ItemKind::Album,
                "Hidden",
                Some(ParentRef::InBatch(7)),
                Some(2010),
                None,
                vec![],
                vec![],
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Old Windows",
                Some(ParentRef::InBatch(8)),
                None,
                n(1, 1),
                vec![],
                vec![f("e.wma", audio_info("asf", "wmav2", 128_000, 10_000))],
            ),
        ],
    )
    .unwrap();
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([7; 16]),
            owner: ImageOwner::Item,
            owner_id: ids[1],
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: w
                .root
                .join("movies")
                .join("poster.jpg")
                .to_string_lossy()
                .into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "covertag1".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    Music {
        lib: lib.id,
        artist_a: ids[0],
        artist_b: ids[7],
        first: ids[1],
        second: ids[5],
        hidden: ids[8],
        t1: ids[2],
        t2: ids[3],
        t3: ids[4],
        alac: ids[6],
        wma: ids[9],
    }
}

/// Alice may not see "Hidden": it is rated FSK 16 and her limit is 12.
pub(crate) async fn limit_alice(w: &World, m: &Music) {
    w.repos
        .set_official_rating(m.hidden, Some("FSK 16"))
        .unwrap();
    for id in [
        m.artist_a, m.artist_b, m.first, m.second, m.t1, m.t2, m.t3, m.alac,
    ] {
        w.repos.set_official_rating(id, Some("FSK 6")).unwrap();
    }
    let root = w.session(&w.login("root").await);
    let mut p = w.core.user(&root, w.alice).unwrap().policy;
    p.parental_rating = Some("12".into());
    w.core.set_policy(&root, w.alice, p).unwrap();
}

fn titles(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            i["title"]
                .as_str()
                .or(i["name"].as_str())
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn the_summary_says_who_has_music() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let r = w.send(get("/music").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["available"], true);
    assert_eq!(v["libraries"][0]["id"], m.lib.to_string());
    assert_eq!(v["artistCount"], 2);
    assert_eq!(v["albumCount"], 3);
    assert_eq!(v["trackCount"], 5);
    // Bob has only the movie library: no music, no counts.
    let v = w.send(get("/music").token(&bob)).await.json();
    assert_eq!(v["available"], false);
    assert_eq!(v["trackCount"], 0);
    // Signed out.
    assert_eq!(w.send(get("/music")).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn artists_list_sorts_pages_and_stays_empty_without_the_library() {
    let w = world();
    let _m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let v = w.send(get("/music/artists").token(&alice)).await.json();
    assert_eq!(titles(&v, "items"), ["Alpha Band", "Beta Choir"]);
    assert_eq!(v["total"], 2);
    assert_eq!(v["sort"], "alpha");
    assert_eq!(v["items"][0]["albumCount"], 2);
    assert_eq!(v["items"][0]["trackCount"], 4);
    assert_eq!(
        v["items"][0]["mbid"],
        "11111111-1111-1111-1111-111111111111"
    );
    let ids: Vec<&str> = v["sorts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["alpha", "newest", "albums"]);
    // The most albums first.
    let v = w
        .send(get("/music/artists?sort=albums").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items")[0], "Alpha Band");
    // Paging by cursor.
    let p1 = w
        .send(get("/music/artists?limit=1").token(&alice))
        .await
        .json();
    assert_eq!(p1["items"].as_array().unwrap().len(), 1);
    let cur = p1["nextCursor"].as_str().unwrap().to_owned();
    let p2 = w
        .send(get(&format!("/music/artists?limit=1&cursor={cur}")).token(&alice))
        .await
        .json();
    assert_eq!(titles(&p2, "items"), ["Beta Choir"]);
    assert!(p2["nextCursor"].is_null());
    // Text filter, and a bad sort is a 400.
    let v = w
        .send(get("/music/artists?q=choir").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Beta Choir"]);
    let r = w
        .send(get("/music/artists?sort=loudest").token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Bob: empty, not an error.
    let r = w.send(get("/music/artists").token(&bob)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["total"], 0);
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn an_artist_has_its_albums_newest_year_first() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let r = w
        .send(get(&format!("/music/artists/{}", m.artist_a)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["artist"]["name"], "Alpha Band");
    assert_eq!(titles(&v, "albums"), ["Second", "First"]);
    assert_eq!(v["albums"][1]["year"], 2001);
    assert_eq!(v["albums"][1]["cover"]["tag"], "covertag1");
    assert_eq!(v["albums"][1]["cover"]["itemId"], m.first.to_string());
    assert_eq!(v["albums"][1]["trackCount"], 3);
    // One song; three songs in under six minutes.
    assert_eq!(v["albums"][0]["kind"], "single");
    assert_eq!(v["albums"][1]["kind"], "ep");
    // Nothing played yet: no top tracks, but the track count is there.
    assert_eq!(v["topTracks"].as_array().unwrap().len(), 0);
    assert_eq!(v["trackCount"], 4);
    let listed = w
        .send(get(&format!("/music/tracks?artistId={}", m.artist_a)).token(&alice))
        .await
        .json();
    assert_eq!(listed["total"], v["trackCount"]);
    // Two plays of one track and one of another: the most played comes first, unplayed ones stay out.
    let s = w.session(&alice);
    w.core.set_played(&s, m.t2, true, None).unwrap();
    w.core.set_played(&s, m.t1, true, None).unwrap();
    let v = w
        .send(get(&format!("/music/artists/{}", m.artist_a)).token(&alice))
        .await
        .json();
    let mut top = titles(&v, "topTracks");
    top.sort();
    assert_eq!(top, ["Opener", "Second Song"]);
    assert_eq!(v["topTracks"][0]["playCount"], 1);
    assert_eq!(v["topTracks"][0]["played"], true);
    assert_eq!(v["trackCount"], 4);
    // Bob and a wrong kind of id: 404.
    let r = w
        .send(get(&format!("/music/artists/{}", m.artist_a)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(get(&format!("/music/artists/{}", m.first)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(get(&format!("/music/artists/{}", w.movie)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_artist_shows_the_credit_of_a_filled_picture_and_text_only_while_they_are_still_there() {
    use engine_domain::artist_profile::{
        ArtistProfileState, OverviewCredit, PictureCredit, profile_key,
    };
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let url = format!("/music/artists/{}", m.artist_a);
    // Nothing filled: no credit fields at all.
    let v = w.send(get(&url).token(&alice)).await.json();
    assert!(v.get("overviewSource").is_none() && v.get("pictureCredit").is_none());
    // The engine filled a picture and a text from Commons and Wikipedia.
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([8; 16]),
            owner: ImageOwner::Item,
            owner_id: m.artist_a,
            kind: "primary".into(),
            idx: 0,
            source: "wikimedia".into(),
            path: w
                .root
                .join("movies")
                .join("poster.jpg")
                .to_string_lossy()
                .into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "wm1".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let text = "Alpha Band is a group.";
    w.repos.set_overview(m.artist_a, Some(text)).unwrap();
    let st = ArtistProfileState {
        at: 1,
        picture_done: true,
        overview_done: true,
        picture: Some(PictureCredit {
            author: Some("Jane Doe".into()),
            license: "CC BY-SA 4.0".into(),
            source_url: "https://commons.wikimedia.org/wiki/File:Alpha.jpg".into(),
            tag: "wm1".into(),
        }),
        overview: Some(OverviewCredit {
            name: "Wikipedia".into(),
            url: "https://en.wikipedia.org/wiki/Alpha_Band".into(),
            license: "CC BY-SA 4.0".into(),
            text: text.into(),
        }),
        ..ArtistProfileState::default()
    };
    SettingRepo::set(
        &w.repos,
        &profile_key(m.artist_a),
        serde_json::to_value(&st).unwrap(),
        1,
    )
    .unwrap();
    let v = w.send(get(&url).token(&alice)).await.json();
    assert_eq!(v["overview"], text);
    assert_eq!(v["artist"]["cover"]["tag"], "wm1");
    assert_eq!(
        v["overviewSource"],
        json!({"name": "Wikipedia", "url": "https://en.wikipedia.org/wiki/Alpha_Band", "license": "CC BY-SA 4.0"})
    );
    assert_eq!(
        v["pictureCredit"],
        json!({"author": "Jane Doe", "license": "CC BY-SA 4.0", "sourceUrl": "https://commons.wikimedia.org/wiki/File:Alpha.jpg"})
    );
    // The list shows the same picture.
    let list = w.send(get("/music/artists").token(&alice)).await.json();
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "Alpha Band" && a["cover"]["tag"] == "wm1")
    );
    // A hand edit of the text and a local picture take the credits away.
    w.repos
        .set_overview(m.artist_a, Some("My own words."))
        .unwrap();
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([8; 16]),
            owner: ImageOwner::Item,
            owner_id: m.artist_a,
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: w
                .root
                .join("movies")
                .join("poster.jpg")
                .to_string_lossy()
                .into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "mine".into(),
            fetched_at: 2,
        },
    )
    .unwrap();
    let v = w.send(get(&url).token(&alice)).await.json();
    assert_eq!(v["overview"], "My own words.");
    assert!(v.get("overviewSource").is_none() && v.get("pictureCredit").is_none());
}

#[tokio::test]
async fn albums_list_by_newest_alpha_year_artist_and_filters() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let list = |q: &str| {
        let q = q.to_owned();
        let (w, alice) = (&w, alice.clone());
        async move {
            w.send(get(&format!("/music/albums{q}")).token(&alice))
                .await
                .json()
        }
    };
    let v = list("").await;
    assert_eq!(v["sort"], "newest");
    assert_eq!(v["total"], 3);
    let v = list("?sort=alpha").await;
    assert_eq!(titles(&v, "items"), ["First", "Hidden", "Second"]);
    let v = list("?sort=year").await;
    assert_eq!(titles(&v, "items"), ["Second", "Hidden", "First"]);
    let v = list("?sort=artist").await;
    assert_eq!(titles(&v, "items"), ["First", "Second", "Hidden"]);
    assert_eq!(v["items"][0]["artist"]["name"], "Alpha Band");
    let v = list("?year=2001").await;
    assert_eq!(titles(&v, "items"), ["First"]);
    let v = list(&format!("?artistId={}", m.artist_b)).await;
    assert_eq!(titles(&v, "items"), ["Hidden"]);
    let v = list("?q=sec").await;
    assert_eq!(titles(&v, "items"), ["Second"]);
    // Sort labels follow the asked language.
    let r = w
        .send(
            get("/music/albums")
                .token(&alice)
                .header("accept-language", "de"),
        )
        .await;
    assert_eq!(r.json()["sorts"][1]["label"], "Zuletzt gehört");
    let r = w
        .send(
            get("/music/albums")
                .token(&alice)
                .header("accept-language", "en-US"),
        )
        .await;
    assert_eq!(r.json()["sorts"][1]["label"], "Recently played");
    // Without the library: empty.
    let r = w.send(get("/music/albums").token(&bob)).await;
    assert_eq!(
        (r.status, r.json()["total"].clone()),
        (StatusCode::OK, json!(0))
    );
    // What was played comes first under "recent".
    let r = w
        .send(
            get(&format!("/user-data/{}", m.t3))
                .method(Method::PATCH)
                .token(&alice)
                .json(json!({"played": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = list("?sort=recent").await;
    assert_eq!(titles(&v, "items"), ["First"]);
}

#[tokio::test]
async fn an_album_reads_in_disc_and_track_order_with_its_total() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let r = w
        .send(get(&format!("/music/albums/{}", m.first)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(titles(&v, "tracks"), ["Opener", "Second Song", "Disc Two"]);
    assert_eq!(v["tracks"][2]["discNumber"], 2);
    assert_eq!(v["tracks"][2]["trackNumber"], 1);
    assert_eq!(v["discCount"], 2);
    assert_eq!(v["trackCount"], 3);
    assert_eq!(v["totalDurationMs"], 350_000);
    assert_eq!(v["discs"][0]["trackCount"], 2);
    assert_eq!(v["discs"][0]["durationMs"], 300_000);
    assert_eq!(v["album"]["cover"]["tag"], "covertag1");
    // A track borrows the album's cover and carries its file's format.
    assert_eq!(v["tracks"][0]["cover"]["itemId"], m.first.to_string());
    let f = &v["tracks"][0]["format"];
    assert_eq!(f["codec"], "mp3");
    assert_eq!(f["bitrateKbps"], 320);
    assert_eq!(f["lossless"], false);
    assert_eq!(f["browserSupport"], "all");
    assert_eq!(v["tracks"][2]["format"]["lossless"], true);
    assert_eq!(v["lossless"], false);
    // 404 without the library, and for a track id.
    let r = w
        .send(get(&format!("/music/albums/{}", m.first)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(get(&format!("/music/albums/{}", m.t1)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_parental_limit_hides_albums_tracks_and_search_hits() {
    let w = world();
    let m = add_music(&w);
    limit_alice(&w, &m).await;
    let alice = w.login("alice").await;
    let v = w.send(get("/music/albums").token(&alice)).await.json();
    assert_eq!(v["total"], 2);
    assert!(!titles(&v, "items").contains(&"Hidden".to_owned()));
    let r = w
        .send(get(&format!("/music/albums/{}", m.hidden)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let v = w
        .send(get("/music/tracks?limit=50").token(&alice))
        .await
        .json();
    assert!(!titles(&v, "items").contains(&"Old Windows".to_owned()));
    assert_eq!(v["total"], 4);
    let r = w
        .send(get(&format!("/music/tracks/{}", m.wma)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let v = w
        .send(get("/music/search?q=windows").token(&alice))
        .await
        .json();
    assert_eq!(v["tracks"].as_array().unwrap().len(), 0);
    let v = w
        .send(get("/music/search?q=hidden").token(&alice))
        .await
        .json();
    assert_eq!(v["albums"].as_array().unwrap().len(), 0);
    // The artist of the hidden album keeps its row but not the album.
    let v = w
        .send(get(&format!("/music/artists/{}", m.artist_b)).token(&alice))
        .await
        .json();
    assert_eq!(v["albums"].as_array().unwrap().len(), 0);
    // The plan of a hidden track is a 404 too.
    let r = w
        .send(
            get(&format!("/music/tracks/{}/plan", m.wma))
                .method(Method::POST)
                .token(&alice)
                .json(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn liked_tracks_come_newest_favourite_first_and_playing_keeps_the_order() {
    use std::sync::atomic::Ordering;
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let patch = |id: Id, body: Value| {
        get(&format!("/user-data/{id}"))
            .method(Method::PATCH)
            .token(&alice)
            .json(body)
    };
    let liked = || async {
        let v = w
            .send(get("/music/tracks?favorite=true").token(&alice))
            .await
            .json();
        (v["sort"].clone(), titles(&v, "items"))
    };
    // t2 first, t1 a minute later: the newest favourite is on top, not the first by name.
    w.clock.fetch_add(1_000, Ordering::SeqCst);
    assert_eq!(
        w.send(patch(m.t2, json!({"isFavorite": true})))
            .await
            .status,
        StatusCode::OK
    );
    w.clock.fetch_add(60_000, Ordering::SeqCst);
    w.send(patch(m.t1, json!({"isFavorite": true}))).await;
    let (sort, names) = liked().await;
    assert_eq!(sort, "liked");
    assert_eq!(names, ["Opener", "Second Song"]);
    // Playing t2 later (and marking it played) does not lift it.
    w.clock.fetch_add(60_000, Ordering::SeqCst);
    w.send(patch(m.t2, json!({"played": true}))).await;
    assert_eq!(liked().await.1, ["Opener", "Second Song"]);
    // Liking t1 again keeps its day; unliking and liking t2 moves t2 to the top.
    w.send(patch(m.t1, json!({"isFavorite": true}))).await;
    w.send(patch(m.t2, json!({"isFavorite": false}))).await;
    assert_eq!(liked().await.1, ["Opener"]);
    w.clock.fetch_add(60_000, Ordering::SeqCst);
    w.send(patch(m.t2, json!({"isFavorite": true}))).await;
    assert_eq!(liked().await.1, ["Second Song", "Opener"]);
    // A named sort wins, and "liked" is on the list of sorts.
    let v = w
        .send(get("/music/tracks?favorite=true&sort=alpha").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Opener", "Second Song"]);
    assert!(
        v["sorts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["id"] == "liked")
    );
}

#[tokio::test]
async fn tracks_list_by_album_search_and_detail() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let v = w
        .send(get(&format!("/music/tracks?albumId={}", m.first)).token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Opener", "Second Song", "Disc Two"]);
    let v = w.send(get("/music/tracks").token(&alice)).await.json();
    assert_eq!(v["total"], 5);
    assert_eq!(titles(&v, "items")[0], "Disc Two");
    let v = w
        .send(get("/music/tracks?q=lossless").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Lossless Apple"]);
    assert_eq!(v["items"][0]["format"]["browserSupport"], "limited");
    let v = w
        .send(get(&format!("/music/tracks/{}", m.t1)).token(&alice))
        .await
        .json();
    assert_eq!(v["track"]["title"], "Opener");
    assert_eq!(v["album"]["title"], "First");
    assert_eq!(v["artist"]["name"], "Alpha Band");
    assert_eq!(v["track"]["artist"]["name"], "Alpha Band");
    let v = w.send(get("/music/tracks").token(&bob)).await.json();
    assert_eq!(v["total"], 0);
    // `ids`: exactly these, in this order; a stranger's or unknown id is left out.
    let unknown = Id::from_bytes([9; 16]);
    let v = w
        .send(get(&format!("/music/tracks?ids={},{unknown},{}", m.t3, m.t1)).token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Disc Two", "Opener"]);
    assert_eq!(v["total"], 2);
    let v = w
        .send(get(&format!("/music/tracks?ids={}", m.t1)).token(&bob))
        .await
        .json();
    assert_eq!(v["total"], 0);
    let r = w.send(get("/music/tracks?ids=nope").token(&alice)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let many: Vec<String> = (0..201u8)
        .map(|i| Id::from_bytes([i; 16]).to_string())
        .collect();
    let r = w
        .send(get(&format!("/music/tracks?ids={}", many.join(","))).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // `sort=album`: newest album first, then disc and track number.
    let v = w
        .send(get(&format!("/music/tracks?artistId={}&sort=album", m.artist_a)).token(&alice))
        .await
        .json();
    assert_eq!(v["sort"], "album");
    assert_eq!(v["total"], 4);
    assert_eq!(
        titles(&v, "items"),
        ["Lossless Apple", "Opener", "Second Song", "Disc Two"]
    );
    let v = w
        .send(
            get(&format!(
                "/music/tracks?artistId={}&sort=album&limit=1&cursor=o1",
                m.artist_a
            ))
            .token(&alice),
        )
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Opener"]);
    let r = w
        .send(get(&format!("/music/tracks/{}", m.t1)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lyrics_come_from_a_file_next_to_the_track_synced_or_plain() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let dir = w.root.join("music");
    std::fs::write(
        dir.join("a.lrc"),
        "[ar:Band]\n[00:12.50]Second\n[00:01.00]First\n",
    )
    .unwrap();
    std::fs::write(dir.join("c.txt"), "Plain one\nPlain two\n").unwrap();
    let url = |id: Id| format!("/music/tracks/{id}/lyrics");
    let v = w.send(get(&url(m.t1)).token(&alice)).await.json();
    assert_eq!(v["synced"], true);
    assert_eq!(v["lines"][0], json!({"startMs": 1000, "text": "First"}));
    assert_eq!(v["lines"][1], json!({"startMs": 12500, "text": "Second"}));
    // No time stamps: plain lines without `startMs`.
    let r = w.send(get(&url(m.t3)).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["synced"], false);
    assert_eq!(v["lines"][1], json!({"text": "Plain two"}));
    // No lyrics: still 200 and an empty list.
    let v = w.send(get(&url(m.t2)).token(&alice)).await.json();
    assert_eq!(v["synced"], false);
    assert_eq!(v["lines"].as_array().map(Vec::len), Some(0));
    // `hasLyrics` on the row is the flag the scan stored (no file is opened for a list).
    ItemRepo::set_has_lyrics(&w.repos, m.t1, true).unwrap();
    let one = w
        .send(get(&format!("/music/tracks/{}", m.t1)).token(&alice))
        .await
        .json();
    assert_eq!(one["track"]["hasLyrics"], true);
    let two = w
        .send(get(&format!("/music/tracks/{}", m.t2)).token(&alice))
        .await
        .json();
    assert_eq!(two["track"]["hasLyrics"], false);
    // A hidden track and an album are 404.
    assert_eq!(
        w.send(get(&url(m.t1)).token(&bob)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(get(&url(m.first)).token(&alice)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn search_finds_artists_albums_and_tracks_and_genres_answer() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let v = w
        .send(get("/music/search?q=alpha").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "artists"), ["Alpha Band"]);
    let v = w
        .send(get("/music/search?q=second").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "albums"), ["Second"]);
    assert_eq!(titles(&v, "tracks"), ["Second Song"]);
    assert_eq!(v["playlists"].as_array().unwrap().len(), 0);
    // The person's own audio playlists are found by name too, nobody else's.
    let made = w
        .send(
            get("/playlists")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"name": "Second Wind", "media": "audio", "itemIds": [m.t1]})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let v = w
        .send(get("/music/search?q=second").token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "playlists"), ["Second Wind"]);
    assert_eq!(v["playlists"][0]["trackCount"], 1);
    let v = w
        .send(get("/music/search?q=second").token(&bob))
        .await
        .json();
    assert_eq!(v["playlists"].as_array().unwrap().len(), 0);
    assert_eq!(
        w.send(get("/music/search").token(&alice)).await.status,
        StatusCode::BAD_REQUEST
    );
    let v = w
        .send(get("/music/search?q=second").token(&bob))
        .await
        .json();
    assert_eq!(v["albums"].as_array().unwrap().len(), 0);
    let r = w.send(get("/music/genres").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["genres"].is_array());
    let r = w.send(get("/music/genres").token(&bob)).await;
    assert_eq!(r.json()["genres"].as_array().unwrap().len(), 0);
}

// The song that is called like that comes before the twelve that only contain it, a small slip is forgiven, and nobody
// without the library hears of it.
#[tokio::test]
async fn music_search_ranks_before_it_cuts_and_knows_the_artist_of_a_song() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let lib = ItemRepo::by_id(&w.repos, m.t1).unwrap().unwrap().library_id;
    let mut songs: Vec<String> = (0..20).map(|n| format!("A Gem {n:02}")).collect();
    songs.push("Gem".into());
    ItemRepo::upsert_batch(
        &w.repos,
        songs
            .iter()
            .map(|t| {
                let album = Some(ParentRef::Existing(m.first));
                node(lib, ItemKind::Track, t, album, None, None, vec![], vec![])
            })
            .collect(),
    )
    .unwrap();
    let ask = async |q: &str, token: &str| {
        w.send(get(&format!("/music/search?q={q}&limit=5")).token(token))
            .await
            .json()
    };
    let v = ask("gem", &alice).await;
    assert_eq!(titles(&v, "tracks").len(), 5);
    assert_eq!(titles(&v, "tracks")[0], "Gem");
    let v = ask("alpha%20band%20opener", &alice).await;
    assert_eq!(titles(&v, "tracks"), ["Opener"]);
    let v = ask("openar", &alice).await;
    assert_eq!(titles(&v, "tracks"), ["Opener"]);
    for q in ["gem", "openar", "alpha%20band%20opener"] {
        let v = ask(q, &bob).await;
        assert!(titles(&v, "tracks").is_empty(), "{q}");
    }
}

fn tag_artist(w: &World, track: Id, artist: &str) {
    let row = ItemRepo::by_id(&w.repos, track).unwrap().unwrap();
    let mut info = audio_info("mp3", "mp3", 320_000, 200_000);
    info.tags = Some(MusicTags {
        artist: Some(artist.into()),
        ..MusicTags::default()
    });
    FileRepo::set_probe(&w.repos, row.files[0].id, info).unwrap();
}

#[tokio::test]
async fn a_guest_has_a_page_their_songs_and_is_found_without_accents() {
    let w = world();
    let m = add_music(&w);
    tag_artist(&w, m.t1, "Alpha Band feat. Björk");
    tag_artist(&w, m.alac, "Alpha Band feat. Björk & Beta Choir");
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let ask = async |p: &str| w.send(get(p).token(&alice)).await;

    let t = ask(&format!("/music/tracks/{}", m.alac)).await.json();
    let t = &t["track"];
    let people = t["artists"].as_array().unwrap();
    assert_eq!(people.len(), 3, "{t}");
    assert_eq!(people[0]["id"], m.artist_a.to_string());
    assert_eq!(people[1]["name"], "Björk");
    // The tag as written, with the first person's page.
    assert_eq!(t["artist"]["name"], "Alpha Band feat. Björk & Beta Choir");
    assert_eq!(t["artist"]["id"], m.artist_a.to_string());
    // A song without a tag of its own names the album artist.
    let plain = ask(&format!("/music/tracks/{}", m.t2)).await.json();
    assert_eq!(plain["track"]["artists"][0]["id"], m.artist_a.to_string());

    let guest = people[1]["id"].as_str().unwrap().to_owned();
    let page = ask(&format!("/music/artists/{guest}")).await;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.json();
    assert_eq!(page["artist"]["name"], "Björk");
    assert_eq!(page["artist"]["albumCount"], 2);
    assert_eq!(page["trackCount"], 2);
    assert_eq!(titles(&page, "albums"), ["Second", "First"]);
    assert!(page["artist"]["mbid"].is_null());
    let v = ask(&format!("/music/tracks?artistId={guest}&sort=alpha"))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["Lossless Apple", "Opener"]);
    let v = ask(&format!("/music/albums?artistId={guest}&sort=alpha"))
        .await
        .json();
    assert_eq!(titles(&v, "items"), ["First", "Second"]);

    // The guest with albums of their own is that album artist.
    let choir = people[2]["id"].as_str().unwrap();
    let v = ask(&format!("/music/artists/{choir}")).await.json();
    assert_eq!(v["artist"]["id"], m.artist_b.to_string());

    let v = ask("/music/search?q=bjork").await.json();
    assert_eq!(titles(&v, "artists"), ["Björk"]);
    assert_eq!(v["artists"][0]["id"], guest);
    assert_eq!(titles(&v, "tracks").len(), 2);
    // Found once, as the album artist.
    let v = ask("/music/search?q=beta").await.json();
    assert_eq!(titles(&v, "artists"), ["Beta Choir"]);

    // Nobody without the music library learns that the guest exists.
    let r = w
        .send(get(&format!("/music/artists/{guest}")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(get(&format!("/music/tracks?artistId={guest}")).token(&bob))
        .await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
}

/// A song names its artist as its file writes the name. That is the album artist, not a second one.
#[tokio::test]
async fn an_artist_written_in_two_ways_is_found_once() {
    let w = world();
    let m = add_music(&w);
    tag_artist(&w, m.t1, "B\u{e9}ta Choir");
    tag_artist(&w, m.alac, "Beta-Choir");
    let alice = w.login("alice").await;
    for q in ["beta", "b%C3%A9ta", "choir"] {
        let r = get(&format!("/music/search?q={q}")).token(&alice);
        let v = w.send(r).await.json();
        assert_eq!(titles(&v, "artists"), ["Beta Choir"], "{q}");
        assert_eq!(v["artists"][0]["id"], m.artist_b.to_string());
    }
    let t = get(&format!("/music/tracks/{}", m.t1)).token(&alice);
    let t = w.send(t).await.json();
    // Their name on the song leads to the page of the album artist.
    let id = t["track"]["artists"][0]["id"].as_str().unwrap();
    let page = get(&format!("/music/artists/{id}")).token(&alice);
    let page = w.send(page).await.json();
    assert_eq!(page["artist"]["id"], m.artist_b.to_string());
}

fn put_queue(ids: &[Id], index: usize) -> Value {
    json!({"trackIds": ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
           "index": index, "positionMs": 1500, "shuffle": true, "repeat": "all"})
}

#[tokio::test]
async fn the_queue_is_set_read_appended_and_changed_per_person() {
    let w = world();
    let m = add_music(&w);
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    // Empty at first.
    let v = w.send(get("/music/queue").token(&alice)).await.json();
    assert_eq!(v["trackIds"].as_array().unwrap().len(), 0);
    assert_eq!(v["repeat"], "off");
    // Set.
    let r = w
        .send(
            get("/music/queue")
                .method(Method::PUT)
                .token(&alice)
                .json(put_queue(&[m.t1, m.t2], 1)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(v["index"], 1);
    assert_eq!(v["currentTrackId"], m.t2.to_string());
    assert_eq!(v["shuffle"], true);
    assert_eq!(v["repeat"], "all");
    assert_eq!(v["positionMs"], 1500);
    assert_eq!(titles(&v, "tracks"), ["Opener", "Second Song"]);
    // Append at the end, then "play next".
    let v = w
        .send(
            get("/music/queue/append")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"trackIds": [m.t3.to_string()]})),
        )
        .await
        .json();
    assert_eq!(titles(&v, "tracks"), ["Opener", "Second Song", "Disc Two"]);
    let v = w
        .send(
            get("/music/queue/append")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"trackIds": [m.alac.to_string()], "next": true})),
        )
        .await
        .json();
    assert_eq!(
        titles(&v, "tracks"),
        ["Opener", "Second Song", "Lossless Apple", "Disc Two"]
    );
    // Move the place and flip the state; the tracks stay.
    let v = w
        .send(
            get("/music/queue")
                .method(Method::PATCH)
                .token(&alice)
                .json(json!({"index": 3, "shuffle": false, "repeat": "one"})),
        )
        .await
        .json();
    assert_eq!(
        (v["index"].clone(), v["repeat"].clone()),
        (json!(3), json!("one"))
    );
    assert_eq!(v["positionMs"], 0);
    assert_eq!(v["currentTrackId"], m.t3.to_string());
    let r = w
        .send(
            get("/music/queue")
                .method(Method::PATCH)
                .token(&alice)
                .json(json!({"index": 9})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Another person has a queue of their own.
    let v = w.send(get("/music/queue").token(&root)).await.json();
    assert_eq!(v["trackIds"].as_array().unwrap().len(), 0);
    // An id that is not a visible track is a 404 and changes nothing.
    let r = w
        .send(
            get("/music/queue")
                .method(Method::PUT)
                .token(&alice)
                .json(put_queue(&[m.t1, w.movie], 0)),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let v = w.send(get("/music/queue").token(&alice)).await.json();
    assert_eq!(v["trackIds"].as_array().unwrap().len(), 4);
    // Clear.
    let r = w
        .send(get("/music/queue").method(Method::DELETE).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.send(get("/music/queue").token(&alice)).await.json();
    assert_eq!(v["trackIds"].as_array().unwrap().len(), 0);
}

/// The phone adds a song while the player in the kitchen reports its place: both stay.
#[tokio::test]
async fn two_devices_that_change_the_queue_at_once_lose_nothing() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let append = |id: Id| {
        w.send(
            get("/music/queue/append")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"trackIds": [id.to_string()]})),
        )
    };
    let place = |ms: i64| {
        w.send(
            get("/music/queue")
                .method(Method::PATCH)
                .token(&alice)
                .json(json!({"positionMs": ms})),
        )
    };
    for round in 1..=40 {
        let (a, b, c) = tokio::join!(append(m.t1), place(round), append(m.t2));
        assert_eq!(
            [a.status, b.status, c.status],
            [StatusCode::OK; 3],
            "round {round}"
        );
        let v = w.send(get("/music/queue").token(&alice)).await.json();
        assert_eq!(
            v["trackIds"].as_array().unwrap().len() as i64,
            2 * round,
            "round {round}"
        );
        assert_eq!(v["positionMs"], round);
    }
}

#[tokio::test]
async fn a_track_that_becomes_hidden_drops_out_of_the_queue_and_the_place_follows() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    // Hidden is visible for now: queue "Opener", "Old Windows", "Second Song", at the last one.
    let r = w
        .send(
            get("/music/queue")
                .method(Method::PUT)
                .token(&alice)
                .json(put_queue(&[m.t1, m.wma, m.t2], 2)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    limit_alice(&w, &m).await;
    let v = w.send(get("/music/queue").token(&alice)).await.json();
    assert_eq!(titles(&v, "tracks"), ["Opener", "Second Song"]);
    assert_eq!(v["index"], 1);
    assert_eq!(v["currentTrackId"], m.t2.to_string());
    assert_eq!(v["positionMs"], 1500);
}

fn caps(containers: &[&str], codecs: &[&str]) -> Value {
    json!({"containers": containers, "audioCodecs": codecs})
}

async fn plan_of(w: &World, token: &str, track: Id, body: Value) -> (StatusCode, Value) {
    let r = w
        .send(
            get(&format!("/music/tracks/{track}/plan"))
                .method(Method::POST)
                .token(token)
                .json(body),
        )
        .await;
    (r.status, r.json())
}

#[tokio::test]
async fn the_plan_gives_a_ranged_direct_url_or_says_why_the_browser_cannot() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    // An MP3 plays in a browser that did not say what it plays (a common profile is assumed).
    let (s, v) = plan_of(&w, &alice, m.t1, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["method"], "direct_play");
    assert_eq!(v["canPlayInBrowser"], true);
    assert_eq!(v["assumedCapabilities"], true);
    assert_eq!(v["supportsRange"], true);
    assert_eq!(v["mime"], "audio/mpeg");
    assert_eq!(v["codec"], "mp3");
    assert_eq!(v["bitrateKbps"], 320);
    assert_eq!(v["durationMs"], 200_000);
    assert_eq!(v["sampleRateHz"], 44_100);
    assert!(v["message"].is_null());
    let url = v["url"]
        .as_str()
        .unwrap()
        .strip_prefix("/swiftly/v1")
        .unwrap()
        .to_owned();
    // The URL answers a Range request with 206 and the asked bytes, no token needed.
    let r = w.send(get(&url).header("range", "bytes=10-19")).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, common::bytes_of(2000)[10..20].to_vec());
    assert!(
        r.headers
            .get("content-range")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("bytes 10-19/")
    );
    // FLAC plays too.
    let (_, v) = plan_of(&w, &alice, m.t3, json!({})).await;
    assert_eq!(v["canPlayInBrowser"], true);
    assert_eq!(v["lossless"], true);
    assert_eq!(v["mime"], "audio/flac");
    // ALAC in an m4a does not (Chrome, Firefox): no URL, the reasons, and a sentence.
    let (s, v) = plan_of(
        &w,
        &alice,
        m.alac,
        json!({"capabilities": caps(&["mp4", "m4a", "mp3"], &["aac", "mp3"])}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["method"], "needs_player");
    assert_eq!(v["canPlayInBrowser"], false);
    assert!(v["url"].is_null());
    assert_eq!(v["assumedCapabilities"], false);
    let reasons = v["reasons"].as_array().unwrap();
    assert!(
        reasons.contains(&json!("audio_codec_unsupported")),
        "{reasons:?}"
    );
    assert!(reasons.contains(&json!("no_transcoder")));
    assert!(v["message"].as_str().unwrap().contains("ALAC"));
    assert_eq!(v["messageKey"], "music.format_not_playable");
    // The same file plays for a browser that lists ALAC (Safari).
    let (_, v) = plan_of(
        &w,
        &alice,
        m.alac,
        json!({"capabilities": caps(&["mp4", "m4a"], &["alac", "aac"])}),
    )
    .await;
    assert_eq!(v["canPlayInBrowser"], true);
    assert!(v["url"].is_string());
    // A saved profile works by id.
    let reg = w
        .send(
            get("/playback/capabilities")
                .method(Method::POST)
                .token(&alice)
                .json(caps(&["mp3"], &["mp3"])),
        )
        .await
        .json();
    let id = reg["capabilitiesId"].as_str().unwrap().to_owned();
    let (_, v) = plan_of(&w, &alice, m.t1, json!({"capabilitiesId": id})).await;
    assert_eq!(v["canPlayInBrowser"], true);
    let (_, v) = plan_of(&w, &alice, m.t3, json!({"capabilitiesId": id})).await;
    assert_eq!(v["canPlayInBrowser"], false);
    // WMA plays nowhere.
    let (_, v) = plan_of(&w, &alice, m.wma, json!({})).await;
    assert_eq!(v["canPlayInBrowser"], false);
    assert!(
        v["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("container_unsupported"))
    );
    // Not a track: 400. A person without the library: 404.
    let (s, _) = plan_of(&w, &alice, m.first, json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let bob = w.login("bob").await;
    let (s, _) = plan_of(&w, &bob, m.t1, json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

struct FakeReleases {
    asked: Mutex<Vec<(Vec<String>, String)>>,
}

impl NewReleaseCatalog for FakeReleases {
    fn recent(&self, artist_mbids: Vec<String>, since: String) -> ReleasesFut<'_> {
        self.asked
            .lock()
            .unwrap()
            .push((artist_mbids.clone(), since));
        let rel = move |mbid: &str, title: &str, date: &str| MusicNewRelease {
            mbid: mbid.into(),
            title: title.into(),
            artist: Some("Alpha Band".into()),
            artist_mbid: artist_mbids[0].clone(),
            primary_type: Some("Album".into()),
            released_on: date.into(),
            cover_url: format!("https://coverartarchive.org/release-group/{mbid}/front-250"),
        };
        Box::pin(async move {
            Ok(vec![
                rel(
                    "bbbbbbbb-1111-1111-1111-111111111111",
                    "Fresh",
                    "2023-11-01",
                ),
                // The library already has this release group ("First").
                rel(
                    "aaaaaaaa-1111-1111-1111-111111111111",
                    "First",
                    "2023-10-01",
                ),
                // Not out yet on the clock of this test (2023-11-14).
                rel(
                    "cccccccc-1111-1111-1111-111111111111",
                    "Tomorrow",
                    "2023-12-24",
                ),
                rel(
                    "dddddddd-1111-1111-1111-111111111111",
                    "Older",
                    "2023-09-01",
                ),
            ])
        })
    }
}

#[tokio::test]
async fn new_releases_ask_for_the_libraries_artists_and_leave_out_what_it_holds() {
    let mut w = world();
    let _m = add_music(&w);
    let alice = w.login("alice").await;
    // No catalog wired: the row says so and is empty.
    let r = w
        .send(get("/music/discover/new-releases").token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["available"], false);
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
    let fake = Arc::new(FakeReleases {
        asked: Mutex::new(Vec::new()),
    });
    let cat: Arc<dyn NewReleaseCatalog> = Arc::<FakeReleases>::clone(&fake);
    w.app = w.app.clone().layer(Extension(cat));
    let alice = w.login("alice").await;
    let v = w
        .send(
            get("/music/discover/new-releases?days=90")
                .token(&alice)
                .header("accept-language", "de"),
        )
        .await
        .json();
    assert_eq!(v["title"], "Neu erschienen");
    assert_eq!(v["available"], true);
    assert_eq!(v["since"], "2023-08-16");
    assert_eq!(titles(&v, "items"), ["Fresh", "Older"]);
    assert_eq!(v["items"][0]["releasedOn"], "2023-11-01");
    assert!(
        v["items"][0]["coverUrl"]
            .as_str()
            .unwrap()
            .contains("coverartarchive.org")
    );
    // One batch, only the artist that has a MusicBrainz id, one call.
    let asked = fake.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, ["11111111-1111-1111-1111-111111111111"]);
    assert_eq!(asked[0].1, "2023-08-16");
    assert!(asked[0].0.len() <= NEW_RELEASE_BATCH);
    // A shorter window and the limit apply.
    let v = w
        .send(get("/music/discover/new-releases?days=30&limit=1").token(&alice))
        .await
        .json();
    assert_eq!(v["since"], "2023-10-15");
    // The person without the library asks nothing.
    let bob = w.login("bob").await;
    let before = fake.asked.lock().unwrap().len();
    let v = w
        .send(get("/music/discover/new-releases").token(&bob))
        .await
        .json();
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    assert_eq!(fake.asked.lock().unwrap().len(), before);
}

struct ThrottledReleases;

impl NewReleaseCatalog for ThrottledReleases {
    fn recent(&self, _artist_mbids: Vec<String>, _since: String) -> ReleasesFut<'_> {
        Box::pin(async {
            Err(engine_domain::EngineError::Busy {
                retry_after: std::time::Duration::from_secs(42),
            })
        })
    }
}

#[tokio::test]
async fn throttled_new_releases_answer_200_with_an_empty_row_and_a_retry_hint() {
    let mut w = world();
    let _m = add_music(&w);
    let cat: Arc<dyn NewReleaseCatalog> = Arc::new(ThrottledReleases);
    w.app = w.app.clone().layer(Extension(cat));
    let alice = w.login("alice").await;
    let r = w
        .send(get("/music/discover/new-releases").token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    assert_eq!(v["partial"], true);
    assert_eq!(v["retryAfterSecs"], 42);
}

struct FakeCovers;

impl engine_domain::music_requests::CoverSource for FakeCovers {
    fn cover(
        &self,
        release_group: bool,
        mbid: String,
        _size: u16,
    ) -> engine_domain::music_requests::CoverFut<'_> {
        Box::pin(async move {
            Ok((release_group && mbid.starts_with("aaaaaaaa")).then(|| {
                engine_domain::music_requests::CoverImage {
                    bytes: vec![0xFF, 0xD8, 0xFF, 1],
                    content_type: "image/jpeg",
                }
            }))
        })
    }
}

struct FakePictures;

impl engine_domain::music_requests::ArtistPictureSource for FakePictures {
    fn picture(&self, mbid: String) -> engine_domain::music_requests::CoverFut<'_> {
        Box::pin(async move {
            if mbid.starts_with("aaaaaaaa") {
                Ok(Some(engine_domain::music_requests::CoverImage {
                    bytes: vec![0xFF, 0xD8, 0xFF, 2],
                    content_type: "image/jpeg",
                }))
            } else if mbid.starts_with("bbbbbbbb") {
                Ok(None)
            } else {
                Err(engine_domain::EngineError::External {
                    provider: "wikimedia".into(),
                })
            }
        })
    }
}

#[tokio::test]
async fn the_artist_picture_route_takes_only_ids_and_never_fails_loudly() {
    let mut w = world();
    let alice = w.login("alice").await;
    let ok = "aaaaaaaa-1111-1111-1111-111111111111";
    let path = |id: &str| format!("/music/artist-picture/{id}");
    // No source wired: 404.
    assert_eq!(
        w.send(get(&path(ok)).token(&alice)).await.status,
        StatusCode::NOT_FOUND
    );
    let src: Arc<dyn engine_domain::music_requests::ArtistPictureSource> = Arc::new(FakePictures);
    w.app = w.app.clone().layer(Extension(src));
    let alice = w.login("alice").await;
    let r = w.send(get(&path(ok)).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    // No picture, and a failure that may pass: both 204, so the tile keeps its letter quietly.
    for id in [
        "bbbbbbbb-1111-1111-1111-111111111111",
        "cccccccc-1111-1111-1111-111111111111",
    ] {
        assert_eq!(
            w.send(get(&path(id)).token(&alice)).await.status,
            StatusCode::NO_CONTENT
        );
    }
    for bad in ["not-an-id", "..%2F..%2Fetc%2Fpasswd"] {
        let s = w.send(get(&path(bad)).token(&alice)).await.status;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::NOT_FOUND,
            "{bad}: {s}"
        );
    }
    assert_eq!(
        w.send(get(&path(ok))).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_cover_route_takes_only_ids_and_needs_a_sign_in() {
    let mut w = world();
    let alice = w.login("alice").await;
    let ok = "aaaaaaaa-1111-1111-1111-111111111111";
    // No cover source wired: 404.
    let r = w
        .send(get(&format!("/music/cover/release-group/{ok}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let src: Arc<dyn engine_domain::music_requests::CoverSource> = Arc::new(FakeCovers);
    w.app = w.app.clone().layer(Extension(src));
    let alice = w.login("alice").await;
    let r = w
        .send(get(&format!("/music/cover/release-group/{ok}?size=500")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert!(
        r.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age=86400")
    );
    // No cover: 204 (no failing request in the browser). A release id the fake does not know: 204.
    let other = "bbbbbbbb-1111-1111-1111-111111111111";
    for path in [
        format!("/music/cover/release-group/{other}"),
        format!("/music/cover/release/{ok}"),
    ] {
        assert_eq!(
            w.send(get(&path).token(&alice)).await.status,
            StatusCode::NO_CONTENT
        );
    }
    // Anything that is not a kind and an id is refused before the source is asked.
    for path in [
        format!("/music/cover/artist/{ok}"),
        "/music/cover/release/not-an-id".to_owned(),
        "/music/cover/release/..%2F..%2Fetc%2Fpasswd".to_owned(),
    ] {
        let s = w.send(get(&path).token(&alice)).await.status;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::NOT_FOUND,
            "{path}: {s}"
        );
    }
    // Signed out: 401.
    let r = w
        .send(get(&format!("/music/cover/release-group/{ok}")))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_home_bundle_answers_every_start_rail_in_one_call() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let s = w.session(&alice);
    // Two of the three tracks of "First" played, two tracks loved.
    w.core.set_played(&s, m.t1, true, None).unwrap();
    w.core.set_played(&s, m.t2, true, None).unwrap();
    w.core.set_favorite(&s, m.t1, true).unwrap();
    w.core.set_favorite(&s, m.t3, true).unwrap();
    let made = w
        .send(
            get("/playlists")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"name": "Road", "media": "audio", "itemIds": [m.t1, m.t2]})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let r = w.send(get("/music/home").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let h = r.json();
    for key in [
        "recentlyHeard",
        "recentlyPlayed",
        "added",
        "frequent",
        "random",
        "playlists",
        "genres",
        "mixes",
    ] {
        assert!(h[key].is_array(), "{key} missing in {h}");
    }
    assert_eq!(h["summary"]["available"], true);
    assert_eq!(h["summary"]["trackCount"], 5);
    // The same rows the separate routes give.
    let recent = w
        .send(get("/music/albums?sort=recent").token(&alice))
        .await
        .json();
    assert_eq!(titles(&h, "recentlyHeard"), titles(&recent, "items"));
    assert_eq!(titles(&h, "recentlyHeard"), ["First"]);
    assert_eq!(titles(&h, "recentlyPlayed"), ["First"]);
    assert_eq!(titles(&h, "frequent"), ["First"]);
    let newest = w
        .send(get("/music/albums?sort=newest").token(&alice))
        .await
        .json();
    assert_eq!(titles(&h, "added"), titles(&newest, "items"));
    let mut random = titles(&h, "random");
    random.sort();
    assert_eq!(random, ["First", "Hidden", "Second"]);
    let loved = w
        .send(get("/music/tracks?favorite=true&sort=newest").token(&alice))
        .await
        .json();
    assert_eq!(h["favourites"]["total"], loved["total"]);
    assert_eq!(h["favourites"]["total"], 2);
    assert_eq!(titles(&h["favourites"], "tracks"), titles(&loved, "items"));
    assert_eq!(titles(&h, "playlists"), ["Road"]);
    assert_eq!(h["playlists"][0]["trackCount"], 2);
    let genres = w.send(get("/music/genres").token(&alice)).await.json();
    assert_eq!(h["genres"], genres["genres"]);
    let mixes = w.send(get("/music/mixes").token(&alice)).await.json();
    assert_eq!(h["mixes"], mixes["mixes"]);
    // The limits cut each rail, and the same seed gives the same random pick again.
    let cut = w
        .send(get("/music/home?random=1&played=1&added=1&favourites=1&seed=a").token(&alice))
        .await
        .json();
    assert_eq!(cut["random"].as_array().unwrap().len(), 1);
    assert_eq!(cut["added"].as_array().unwrap().len(), 1);
    assert_eq!(cut["favourites"]["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(cut["favourites"]["total"], 2);
    let again = w
        .send(get("/music/home?random=1&played=1&added=1&favourites=1&seed=a").token(&alice))
        .await
        .json();
    assert_eq!(cut["random"], again["random"]);
    // Without a seed the pick is fresh on every request (the random row differs on each
    // open): over many asks of 1 out of 3 albums, more than one album shows up.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let r = w
            .send(get("/music/home?random=1").token(&alice))
            .await
            .json();
        seen.insert(r["random"][0]["id"].to_string());
    }
    assert!(seen.len() > 1, "the random row never changed: {seen:?}");
    // Bob has no music library: every key is there and empty.
    let b = w.send(get("/music/home").token(&bob)).await.json();
    assert_eq!(b["summary"]["available"], false);
    for key in [
        "recentlyHeard",
        "recentlyPlayed",
        "added",
        "frequent",
        "random",
        "playlists",
        "genres",
        "mixes",
    ] {
        assert_eq!(b[key].as_array().unwrap().len(), 0, "{key}");
    }
    assert_eq!(b["favourites"]["total"], 0);
    assert_eq!(b["favourites"]["tracks"].as_array().unwrap().len(), 0);
    assert_eq!(
        w.send(get("/music/home")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_music_playlist_reads_as_track_rows_with_entry_ids() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let made = w
        .send(
            get("/playlists")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"name": "Road", "media": "audio", "itemIds": [m.t1, m.t2, m.t3]})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let id = made.json()["id"].as_str().unwrap().to_owned();
    // A video playlist is not a music playlist.
    let films = w
        .send(
            get("/playlists")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"name": "Films", "media": "video", "itemIds": [w.movie]})),
        )
        .await;
    assert_eq!(films.status, StatusCode::CREATED);
    let film_id = films.json()["id"].as_str().unwrap().to_owned();

    let list = w.send(get("/music/playlists").token(&alice)).await.json();
    assert_eq!(titles(&list, "playlists"), ["Road"]);
    assert_eq!(list["playlists"][0]["id"], id);
    assert_eq!(list["playlists"][0]["trackCount"], 3);
    assert_eq!(list["playlists"][0]["cover"]["tag"], "covertag1");

    let v = w
        .send(get(&format!("/music/playlists/{id}")).token(&alice))
        .await
        .json();
    assert_eq!(v["playlist"]["name"], "Road");
    assert_eq!(titles(&v, "tracks"), ["Opener", "Second Song", "Disc Two"]);
    let entries = v["entryIds"].as_array().unwrap().clone();
    assert_eq!(entries.len(), 3);
    // The tracks carry their file format, as in every other track list.
    assert_eq!(v["tracks"][0]["format"]["container"], "mp3");

    // The entry id is what the v1 edit route takes: remove the middle place.
    let r = w
        .send(
            get(&format!("/playlists/{id}/items/remove"))
                .method(Method::POST)
                .token(&alice)
                .json(json!({"entryIds": [entries[1]]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w
        .send(get(&format!("/music/playlists/{id}")).token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "tracks"), ["Opener", "Disc Two"]);
    assert_eq!(v["entryIds"], json!([entries[0], entries[2]]));
    assert_eq!(v["playlist"]["trackCount"], 2);

    // Not a music playlist, not Bob's, not there: 404.
    for who in [(&alice, &film_id), (&bob, &id)] {
        let r = w
            .send(get(&format!("/music/playlists/{}", who.1)).token(who.0))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", who.1);
    }
    let list = w.send(get("/music/playlists").token(&bob)).await.json();
    assert_eq!(list["playlists"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_playlist_file_of_the_library_is_a_read_only_music_playlist() {
    let w = world();
    let m = add_music(&w);
    ItemRepo::set_tree_playlists(
        &w.repos,
        m.lib,
        vec![TreePlaylist {
            rel_path: "Lists/Road.m3u".into(),
            name: "Road".into(),
            tracks: vec![m.t3, m.t1],
            missing: 2,
        }],
        false,
        1,
    )
    .unwrap();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let list = w.send(get("/music/playlists").token(&alice)).await.json();
    assert_eq!(titles(&list, "playlists"), ["Road"]);
    assert_eq!(list["playlists"][0]["trackCount"], 2);
    let id = list["playlists"][0]["id"].as_str().unwrap().to_owned();
    let v = w
        .send(get(&format!("/music/playlists/{id}")).token(&alice))
        .await
        .json();
    assert_eq!(titles(&v, "tracks"), ["Disc Two", "Opener"]);
    let entries = v["entryIds"].as_array().unwrap().clone();
    assert_eq!(entries.len(), 2);
    // Not editable: no remove, no rename, no delete.
    let r = w
        .send(
            get(&format!("/playlists/{id}/items/remove"))
                .method(Method::POST)
                .token(&alice)
                .json(json!({"entryIds": [entries[0]]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(
            get(&format!("/playlists/{id}"))
                .method(Method::DELETE)
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Somebody without access to the library sees nothing.
    let list = w.send(get("/music/playlists").token(&bob)).await.json();
    assert_eq!(list["playlists"].as_array().unwrap().len(), 0);
    let r = w
        .send(get(&format!("/music/playlists/{id}")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_second_read_of_an_album_with_the_etag_answers_304() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let uri = format!("/music/albums/{}", m.first);
    let first = w.send(get(&uri).token(&alice)).await;
    assert_eq!(first.status, StatusCode::OK);
    let tag = first.headers["etag"].to_str().unwrap().to_owned();
    assert!(tag.starts_with("W/\""), "{tag}");
    assert_eq!(first.headers["cache-control"], "private, no-cache");

    // Same tag: 304, same ETag, no body.
    let again = w
        .send(get(&uri).token(&alice).header("if-none-match", &tag))
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert_eq!(again.headers["etag"].to_str().unwrap(), tag);
    assert!(again.body.is_empty());
    // A list of tags, and a star that counts for nothing.
    let listed = format!("\"other\", {tag}");
    let r = w
        .send(get(&uri).token(&alice).header("if-none-match", &listed))
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    let r = w
        .send(get(&uri).token(&alice).header("if-none-match", "*"))
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // A change behind the answer changes the tag: 200 with the new body and tag.
    let s = w.session(&alice);
    w.core.set_favorite(&s, m.t1, true).unwrap();
    let changed = w
        .send(get(&uri).token(&alice).header("if-none-match", &tag))
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_ne!(changed.headers["etag"].to_str().unwrap(), tag);
    assert_eq!(changed.json()["tracks"][0]["isFavorite"], true);

    // Errors and the queue's writes carry no tag; a home read has its own.
    let missing = w
        .send(get(&format!("/music/albums/{}", m.t1)).token(&alice))
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(missing.headers.get("etag").is_none());
    let put = w
        .send(
            get("/music/queue")
                .method(Method::PUT)
                .token(&alice)
                .json(put_queue(&[m.t1], 0)),
        )
        .await;
    assert_eq!(put.status, StatusCode::OK);
    assert!(put.headers.get("etag").is_none());
    // The random rail is fresh per request, so only a seeded home can answer 304.
    let home = w.send(get("/music/home?seed=x").token(&alice)).await;
    let home_tag = home.headers["etag"].to_str().unwrap().to_owned();
    let r = w
        .send(
            get("/music/home?seed=x")
                .token(&alice)
                .header("if-none-match", &home_tag),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    // Another person's tag of the same route does not match their body.
    let bob = w.login("bob").await;
    let r = w
        .send(
            get("/music/home?seed=x")
                .token(&bob)
                .header("if-none-match", &home_tag),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn an_artist_page_has_the_albums_of_others_they_are_on() {
    let mut w = world();
    let m = add_music(&w);
    tag_artist(&w, m.t1, "Alpha Band feat. Björk");
    tag_artist(&w, m.wma, "Beta Choir feat. Alpha Band");
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let path = |id: &str| format!("/music/artists/{id}/related");
    let a = m.artist_a.to_string();

    // The own library never asks for the switch of the music from outside.
    let on = w.app.clone();
    for app in [common::without_music(&w), on] {
        w.app = app;
        let r = w.send(get(&path(&a)).token(&alice)).await;
        assert_eq!(r.status, StatusCode::OK);
        let v = r.json();
        assert_eq!(titles(&v, "appearsOn"), ["Hidden"], "never their own: {v}");
        assert_eq!(v["appearsOn"][0]["artist"]["name"], "Beta Choir");
        assert_eq!(v["similar"], json!([]));
    }
    // Beta Choir is on no album of somebody else.
    let v = w
        .send(get(&path(&m.artist_b.to_string())).token(&alice))
        .await
        .json();
    assert_eq!(v, json!({"similar": [], "appearsOn": []}));

    // A guest's page names every album already.
    let t = w
        .send(get(&format!("/music/tracks/{}", m.t1)).token(&alice))
        .await
        .json();
    let guest = t["track"]["artists"][1]["id"].as_str().unwrap().to_owned();
    let r = w.send(get(&path(&guest)).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!({"similar": [], "appearsOn": []}));

    // An album, an unknown id, and a person without the library.
    for (id, who) in [
        (m.first.to_string(), &alice),
        (Id::from_bytes([0xee; 16]).to_string(), &alice),
        (a.clone(), &bob),
        (guest, &bob),
    ] {
        let r = w.send(get(&path(&id)).token(who)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
    }

    limit_alice(&w, &m).await;
    let alice = w.login("alice").await;
    let v = w.send(get(&path(&a)).token(&alice)).await.json();
    assert_eq!(v["appearsOn"], json!([]), "the album is rated too high");
}

#[tokio::test]
async fn all_songs_come_in_a_random_order_each_once() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let page = async |q: &str| {
        let r = w
            .send(get(&format!("/music/tracks?sort=random{q}")).token(&alice))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{q}");
        r.json()
    };
    // Every page after the first by its cursor alone, one song at a time.
    let walk = async |q: &str| {
        let mut v = page(&format!("&limit=1{q}")).await;
        let mut out = titles(&v, "items");
        while let Some(c) = v["nextCursor"].as_str() {
            v = page(&format!("&limit=1&cursor={c}")).await;
            out.extend(titles(&v, "items"));
            assert!(out.len() <= 5, "{out:?}");
        }
        out
    };
    let sorted = |mut t: Vec<String>| {
        t.sort();
        t
    };
    let all = [
        "Disc Two",
        "Lossless Apple",
        "Old Windows",
        "Opener",
        "Second Song",
    ];
    assert_eq!(sorted(walk("").await), all);
    let one = walk("&seed=one").await;
    assert_eq!(sorted(one.clone()), all);

    // The same seed: the same order, in one page or in many, and with a plain cursor.
    let v = page("&seed=one").await;
    assert_eq!((&v["sort"], &v["total"]), (&json!("random"), &json!(5)));
    assert_eq!(titles(&v, "items"), one);
    let rest = page("&seed=one&cursor=o3").await;
    assert_eq!(titles(&rest, "items"), one[3..]);
    // Another seed is another order: of 20 at least one differs.
    let mut other = false;
    for n in 0..20 {
        other |= titles(&page(&format!("&seed={n}")).await, "items") != one;
    }
    assert!(other);

    // The filters stay, and a list of sorts for a menu does not name it.
    let of_one = format!("&seed=one&artistId={}", m.artist_a);
    assert_eq!(page(&of_one).await["total"], 4);
    let sorts = v["sorts"].as_array().unwrap();
    assert!(sorts.iter().all(|s| s["id"] != "random"), "{sorts:?}");
    // Without a seed a page in the middle belongs to no order.
    for bad in ["&cursor=o2", "&cursor=o2rxyz", "&cursor=r1"] {
        let r = w
            .send(get(&format!("/music/tracks?sort=random{bad}")).token(&alice))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Only songs: albums and artists have no such order.
    let r = w.send(get("/music/albums?sort=random").token(&alice)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = w.send(get("/music/tracks?sort=random").token(&bob)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["total"], 0);
    limit_alice(&w, &m).await;
    let alice = w.login("alice").await;
    let r = w.send(get("/music/tracks?sort=random").token(&alice)).await;
    let v = r.json();
    assert_eq!(v["total"], 4, "the song of the hidden album is out: {v}");
}
