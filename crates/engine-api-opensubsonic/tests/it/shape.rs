//! The shape of the answers, in XML and JSON, and the browse and list endpoints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};

use crate::common::*;
use engine_domain::{FileRepo, Gain, ItemRepo, MusicTags, Tier1Info};

#[tokio::test]
async fn xml_is_the_default_and_json_has_the_same_content() {
    let w = world();
    let x = w.get("/rest/getAlbum?u=alice&p=secret-pass").await;
    assert_eq!(x.status, StatusCode::OK);
    assert!(x.text().contains("<subsonic-response"), "{}", x.text());
    assert!(x.text().contains("status=\"failed\""));
    assert!(x.text().contains("<error code=\"10\""), "{}", x.text());
    assert!(
        x.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/xml")
    );

    let id = w.safe;
    let xml = w
        .get(&format!(
            "/rest/getAlbum.view?u=alice&p=secret-pass&id={id}"
        ))
        .await
        .text();
    assert!(xml.starts_with("<?xml"), "{xml}");
    assert!(xml.contains("xmlns=\"http://subsonic.org/restapi\""));
    assert!(xml.contains("status=\"ok\"") && xml.contains("<album "));
    assert_eq!(xml.matches("<song ").count(), 2, "{xml}");
    assert!(xml.contains("title=\"Song One\"") && xml.contains("contentType=\"audio/flac\""));

    let j = w.call("alice", &format!("getAlbum?id={id}")).await;
    assert_eq!(j["status"], "ok");
    let a = &j["album"];
    assert_eq!(a["name"], "Safe Album");
    assert_eq!(a["artist"], "Band");
    assert_eq!(a["artistId"], w.artist.to_string());
    assert_eq!(a["songCount"], 2);
    assert_eq!(a["duration"], 400);
    assert_eq!(a["year"], 2021);
    assert_eq!(a["coverArt"], w.safe.to_string());
    assert_eq!(names(&a["song"]), ["Song One", "Song Two"]);
    let s = &a["song"][0];
    assert_eq!(s["id"], w.song1.to_string());
    assert_eq!(s["parent"], w.safe.to_string());
    assert_eq!(s["albumId"], w.safe.to_string());
    assert_eq!(s["album"], "Safe Album");
    assert_eq!(s["artist"], "Band");
    assert_eq!(s["track"], 1);
    assert_eq!(s["discNumber"], 1);
    assert_eq!(s["suffix"], "flac");
    assert_eq!(s["contentType"], "audio/flac");
    assert_eq!(s["size"], 4000);
    assert_eq!(s["duration"], 200);
    assert_eq!(s["bitRate"], 900);
    assert_eq!(s["samplingRate"], 44_100);
    assert_eq!(s["bitDepth"], 16);
    assert_eq!(s["isDir"], false);
    assert_eq!(s["type"], "music");
    assert!(s["created"].as_str().unwrap().ends_with('Z'));
    assert_eq!(s["coverArt"], w.safe.to_string());
    let path = s["path"].as_str().unwrap();
    assert!(
        !path.contains("engine-osub"),
        "never where the file lies: {path}"
    );
}

#[tokio::test]
async fn jsonp_wraps_the_json_and_refuses_a_bad_callback() {
    let w = world();
    let r = w
        .get("/rest/ping?u=alice&p=secret-pass&f=jsonp&callback=cb")
        .await;
    assert!(r.text().starts_with("cb({"), "{}", r.text());
    let r = w
        .get("/rest/ping?u=alice&p=secret-pass&f=jsonp&callback=a();alert(1)//")
        .await;
    assert!(
        r.text().starts_with("{\"subsonic-response\""),
        "{}",
        r.text()
    );
}

#[tokio::test]
async fn artists_indexes_and_directories() {
    let w = world();
    let a = w.call("alice", "getArtists").await;
    assert_eq!(a["artists"]["index"][0]["name"], "B");
    let band = &a["artists"]["index"][0]["artist"][0];
    assert_eq!(band["name"], "Band");
    assert_eq!(band["albumCount"], 2);
    let i = w.call("alice", "getIndexes").await;
    assert_eq!(
        i["indexes"]["index"][0]["artist"][0]["id"],
        w.artist.to_string()
    );
    let one = w.call("alice", &format!("getArtist?id={}", w.artist)).await;
    assert_eq!(
        names(&one["artist"]["album"]),
        ["Hidden Album", "Safe Album"]
    );
    let dir = w
        .call("alice", &format!("getMusicDirectory?id={}", w.artist))
        .await;
    assert_eq!(dir["directory"]["name"], "Band");
    assert_eq!(dir["directory"]["child"][0]["isDir"], true);
    let dir = w
        .call("alice", &format!("getMusicDirectory?id={}", w.safe))
        .await;
    assert_eq!(names(&dir["directory"]["child"]), ["Song One", "Song Two"]);
    assert_eq!(dir["directory"]["parent"], w.artist.to_string());
    let s = w.call("alice", &format!("getSong?id={}", w.song2)).await;
    assert_eq!(s["song"]["title"], "Song Two");
    let f = w.call("alice", "getMusicFolders").await;
    assert_eq!(f["musicFolders"]["musicFolder"][0]["name"], "Music");
    assert_eq!(
        w.call("alice", "getAlbum?id=zzz").await["error"]["code"],
        70
    );
    assert_eq!(
        w.call("alice", &format!("getAlbum?id={}", w.song1)).await["error"]["code"],
        70
    );
}

#[tokio::test]
async fn album_lists_of_every_type() {
    let w = world();
    for kind in [
        "newest",
        "alphabeticalByName",
        "alphabeticalByArtist",
        "random",
        "highest",
        "frequent",
        "recent",
        "starred",
        "byYear&fromYear=2020&toYear=2022",
        "byYear&fromYear=2022&toYear=2020",
    ] {
        let j = w
            .call("alice", &format!("getAlbumList2?type={kind}&size=10"))
            .await;
        assert_eq!(j["status"], "ok", "{kind}: {j}");
    }
    let j = w
        .call("alice", "getAlbumList2?type=alphabeticalByName")
        .await;
    assert_eq!(
        names(&j["albumList2"]["album"]),
        ["Hidden Album", "Safe Album"]
    );
    let j = w
        .call(
            "alice",
            "getAlbumList2?type=alphabeticalByName&size=1&offset=1",
        )
        .await;
    assert_eq!(names(&j["albumList2"]["album"]), ["Safe Album"]);
    let j = w
        .call("alice", "getAlbumList?type=alphabeticalByName")
        .await;
    let first = &j["albumList"]["album"][0];
    assert_eq!(first["isDir"], true);
    assert_eq!(first["title"], "Hidden Album");
    let j = w
        .call(
            "alice",
            "getAlbumList2?type=byYear&fromYear=1990&toYear=1999",
        )
        .await;
    assert!(
        j["albumList2"]["album"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(
        w.call("alice", "getAlbumList2?type=bogus").await["error"]["code"],
        10
    );
    assert_eq!(w.call("alice", "getAlbumList2").await["error"]["code"], 10);
}

#[tokio::test]
async fn search_and_random_songs() {
    let w = world();
    let j = w.call("alice", "search3?query=song").await;
    assert_eq!(
        names(&j["searchResult3"]["song"]),
        ["Song One", "Song Two", "Secret Song"]
    );
    let j = w.call("alice", "search3?query=Band").await;
    assert_eq!(names(&j["searchResult3"]["artist"]), ["Band"]);
    let j = w.call("alice", "search3?query=safe").await;
    assert_eq!(names(&j["searchResult3"]["album"]), ["Safe Album"]);
    let j = w
        .call("alice", "search3?query=%22%22&songCount=2&songOffset=1")
        .await;
    assert_eq!(j["searchResult3"]["song"].as_array().unwrap().len(), 2);
    let j = w.call("alice", "getRandomSongs?size=2").await;
    assert_eq!(j["randomSongs"]["song"].as_array().unwrap().len(), 2);
    let xml = w
        .get("/rest/search3?u=alice&p=secret-pass&query=one")
        .await
        .text();
    assert!(
        xml.contains("<searchResult3>") && xml.contains("<song "),
        "{xml}"
    );
}

/// The song that is called like this comes first, whatever the alphabet says, and a small mistake
/// finds it too.
#[tokio::test]
async fn search_puts_the_closest_first() {
    let w = world();
    w.add_songs("Later", 2001, &["A Boot", "Boot", "Schöne Welt"], "x.flac");
    for e in ["search2", "search3"] {
        let key = format!("searchResult{}", &e[6..]);
        let j = w
            .call("alice", &format!("{e}?query=boot&songCount=1"))
            .await;
        assert_eq!(names(&j[&key]["song"]), ["Boot"], "{e}");
        let j = w
            .call("alice", &format!("{e}?query=boot&songCount=1&songOffset=1"))
            .await;
        assert_eq!(names(&j[&key]["song"]), ["A Boot"], "{e}");
        for q in ["schoene", "schonne%20welt"] {
            let j = w.call("alice", &format!("{e}?query={q}")).await;
            assert_eq!(names(&j[&key]["song"]), ["Schöne Welt"], "{e} {q}");
        }
    }
}

#[tokio::test]
async fn music_off_answers_error_zero_with_a_clear_text() {
    let w = world_music_off();
    let j = w.call("alice", "getArtists").await;
    assert_eq!(j["status"], "failed");
    assert_eq!(j["error"]["code"], 0);
    assert!(
        j["error"]["message"]
            .as_str()
            .unwrap()
            .contains("switched off")
    );
    for e in [
        "getAlbumList2?type=newest",
        "search3?query=a",
        "getRandomSongs",
        "getMusicFolders",
    ] {
        assert_eq!(w.call("alice", e).await["error"]["code"], 0, "{e}");
    }
    assert_eq!(w.call("alice", "ping").await["status"], "ok");
}

#[tokio::test]
async fn preflight_and_answers_carry_cors_headers_for_browser_clients() {
    let w = world();
    let r = w
        .send(
            Method::OPTIONS,
            "/rest/getArtists.view",
            &[
                ("origin", "https://feishin.example"),
                ("access-control-request-method", "GET"),
                ("access-control-request-headers", "authorization,x-custom"),
            ],
            None,
        )
        .await;
    assert!(r.status.is_success(), "{}", r.status);
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    assert!(
        r.headers["access-control-allow-methods"]
            .to_str()
            .unwrap()
            .contains("POST")
    );
    assert_eq!(
        r.headers["access-control-allow-headers"],
        "authorization,x-custom"
    );
    assert!(!r.headers.contains_key("access-control-allow-credentials"));
    let r = w.get("/rest/ping?f=json").await;
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    let r = w.get("/rest/getArtists?u=alice&p=wrong&f=json").await;
    assert_eq!(r.headers["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn get_genres_counts_songs_and_albums_the_person_may_see() {
    let w = world();
    let j = w.call("alice", "getGenres").await;
    let list = j["genres"]["genre"].as_array().unwrap();
    let find = |n: &str| list.iter().find(|g| g["value"] == n).cloned();
    let rock = find("Rock").unwrap();
    assert_eq!(
        (rock["songCount"].as_u64(), rock["albumCount"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(find("Jazz").unwrap()["songCount"], 1);
    assert_eq!(find("Metal").unwrap()["songCount"], 1);
    // Bob's age limit hides the R-rated album and with it the only Metal song.
    let j = w.call("bob", "getGenres").await;
    let list = j["genres"]["genre"].as_array().unwrap();
    assert!(list.iter().all(|g| g["value"] != "Metal"), "{list:?}");
    assert!(list.iter().any(|g| g["value"] == "Rock"));
    // Carl may use no library: the same answer as every other music call.
    assert_eq!(w.call("carl", "getGenres").await["status"], "failed");
    let x = w.get("/rest/getGenres?u=alice&p=secret-pass").await.text();
    assert!(x.contains("<genre") && x.contains("songCount="), "{x}");
}

#[tokio::test]
async fn startup_calls_of_music_apps_get_empty_lists_not_error_70() {
    let w = world();
    for (call, key) in [
        ("getNowPlaying", "nowPlaying"),
        ("getBookmarks", "bookmarks"),
        ("getInternetRadioStations", "internetRadioStations"),
        ("getShares", "shares"),
        ("getPodcasts", "podcasts"),
        ("getNewestPodcasts", "newestPodcasts"),
        ("getVideos", "videos"),
    ] {
        let j = w.call("alice", call).await;
        assert_eq!(j["status"], "ok", "{call}");
        assert!(j[key].is_object(), "{call}");
    }
    assert_eq!(w.call("alice", "getPlayQueue").await["status"], "ok");
}

#[tokio::test]
async fn no_access_to_music_is_told_apart_from_music_switched_off() {
    let w = world();
    let j = w.call("carl", "getArtists").await;
    assert_eq!(j["error"]["code"], 0);
    let m = j["error"]["message"].as_str().unwrap();
    assert!(m.contains("no access"), "{m}");
    assert!(!m.contains("switched off"), "{m}");
    let off = world_music_off().call("carl", "getArtists").await;
    assert!(
        off["error"]["message"]
            .as_str()
            .unwrap()
            .contains("switched off")
    );
}

#[tokio::test]
async fn jukebox_is_answered_as_navidrome_does_with_the_silent_generic_error() {
    let w = world();
    let j = w.call("alice", "jukeboxControl?action=status").await;
    assert_eq!(j["status"], "failed");
    assert_eq!(j["error"]["code"], 0, "{j}");
}

#[tokio::test]
async fn artists_carry_a_picture_and_the_artist_info_links_it() {
    let w = world();
    let id = w.artist.to_string();
    let all = w.call("alice", "getArtists").await;
    let first = &all["artists"]["index"][0]["artist"][0];
    assert_eq!(first["coverArt"], id.as_str(), "{all}");
    let ix = w.call("alice", "getIndexes").await;
    assert_eq!(
        ix["indexes"]["index"][0]["artist"][0]["coverArt"],
        id.as_str()
    );

    let url = format!("/rest/getArtistInfo2?id={id}&u=alice&p=secret-pass&f=json&c=t&v=1.16.1");
    let r = w
        .send(Method::GET, &url, &[("host", "engine.test:8096")], None)
        .await;
    let info = &r.json()["artistInfo2"];
    let want = format!("http://engine.test:8096/Items/{}/Images/Primary", w.safe);
    for k in ["smallImageUrl", "mediumImageUrl", "largeImageUrl"] {
        let u = info[k].as_str().unwrap_or_else(|| panic!("{k}: {info}"));
        assert!(u.starts_with(&want), "{u}");
        assert!(
            !u.contains("secret") && !u.contains("p=") && !u.contains("token"),
            "{u}"
        );
    }
    let url = format!("/rest/getArtist?id={id}&u=alice&p=secret-pass&f=json&c=t&v=1.16.1");
    let r = w
        .send(Method::GET, &url, &[("host", "engine.test:8096")], None)
        .await;
    let a = &r.json()["artist"];
    assert_eq!(a["coverArt"], id.as_str());
    assert!(a["artistImageUrl"].as_str().unwrap().starts_with(&want));
}

/// `replayGain` on a song from the file tags; absent without tags.
#[tokio::test]
async fn song_carries_replay_gain_from_the_tags() {
    let w = world();
    let file = ItemRepo::by_id(&w.store, w.song1).unwrap().unwrap().files[0].id;
    FileRepo::set_probe(
        &w.store,
        file,
        Tier1Info {
            container: "flac".into(),
            duration_ms: Some(200_000),
            bitrate: Some(900_000),
            streams: vec![],
            tags: Some(MusicTags {
                gain: Some(Gain {
                    track_db: Some(-7.25),
                    album_db: Some(-6.0),
                    track_peak: Some(0.97),
                    album_peak: None,
                }),
                ..MusicTags::default()
            }),
        },
    )
    .unwrap();
    let r = w
        .get(&format!(
            "/rest/getSong?id={}&u=alice&p=secret-pass&f=json",
            w.song1
        ))
        .await;
    let song = &r.json()["song"];
    assert_eq!(song["replayGain"]["trackGain"], -7.25, "{song}");
    assert_eq!(song["replayGain"]["albumGain"], -6.0);
    assert_eq!(song["replayGain"]["trackPeak"], 0.97);
    assert!(song["replayGain"].get("albumPeak").is_none());
    let r = w
        .get(&format!(
            "/rest/getSong?id={}&u=alice&p=secret-pass&f=json",
            w.song2
        ))
        .await;
    assert!(r.json()["song"].get("replayGain").is_none());
}

/// An app saves its queue while another device changes shuffle: that change stays. A real race, 30
/// saves long.
#[tokio::test]
async fn saving_the_queue_keeps_what_another_device_changes_at_the_same_moment() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let w = world();
    let (s1, s2) = (w.song1, w.song2);
    let save = format!("/rest/savePlayQueue?u=alice&p=secret-pass&f=json&id={s1}&id={s2}");
    assert_eq!(w.get(&save).await.json()["status"], "ok");
    let alice = w.core.app_user_by_id(w.alice).unwrap().unwrap();
    let s = w
        .core
        .app_accept(alice, "other", "127.0.0.1", true)
        .unwrap();
    let (core, done) = (w.core.clone(), Arc::new(AtomicBool::new(false)));
    let end = Arc::clone(&done);
    let other = std::thread::spawn(move || {
        let (mut on, mut lost) = (false, 0);
        while !end.load(Ordering::SeqCst) {
            on = !on;
            let set = core.edit_music_queue(&s, |q| {
                q.shuffle = on;
                Ok(())
            });
            set.unwrap();
            std::thread::yield_now();
            lost += usize::from(core.music_queue(&s).unwrap().shuffle != on);
        }
        lost
    });
    for _ in 0..30 {
        assert_eq!(w.get(&save).await.json()["status"], "ok");
    }
    done.store(true, Ordering::SeqCst);
    assert_eq!(other.join().unwrap(), 0);
}

/// The play queue is saved on the server and read back (also on the Swiftly queue), `getTopSongs`
/// lists an artist's songs by play count, `getLyrics` answers the plain text.
#[tokio::test]
async fn play_queue_top_songs_and_plain_lyrics() {
    let w = world();
    let a = "u=alice&p=secret-pass&f=json";
    // Nothing saved: an empty answer.
    let r = w.get(&format!("/rest/getPlayQueue?{a}")).await;
    assert_eq!(r.json()["status"], "ok");
    assert!(r.json().get("playQueue").is_none());
    let (s1, s2) = (w.song1.to_string(), w.song2.to_string());
    let r = w
        .get(&format!(
            "/rest/savePlayQueue?{a}&id={s1}&id={s2}&current={s2}&position=4200"
        ))
        .await;
    assert_eq!(r.json()["status"], "ok", "{}", r.json());
    let q = &w.get(&format!("/rest/getPlayQueue?{a}")).await.json()["playQueue"];
    assert_eq!(q["entry"].as_array().unwrap().len(), 2, "{q}");
    assert_eq!(
        q["current"].as_str().unwrap(),
        q["entry"][1]["id"].as_str().unwrap()
    );
    assert_eq!(q["position"], 4200);
    // A song the person cannot see is refused, the saved queue stays.
    let secret = w.secret_song.to_string();
    let r = w
        .get(&format!(
            "/rest/savePlayQueue?u=bob&p=secret-pass&f=json&id={secret}"
        ))
        .await;
    assert_eq!(r.json()["status"], "failed");
    // No id: the queue is emptied.
    w.get(&format!("/rest/savePlayQueue?{a}")).await;
    assert!(
        w.get(&format!("/rest/getPlayQueue?{a}"))
            .await
            .json()
            .get("playQueue")
            .is_none()
    );
    // Top songs: song two was played twice, song one once.
    for id in [&s2, &s2, &s1] {
        w.get(&format!("/rest/scrobble?{a}&id={id}&submission=true"))
            .await;
    }
    let top = w
        .get(&format!("/rest/getTopSongs?{a}&artist=band&count=5"))
        .await
        .json();
    let list = top["topSongs"]["song"]
        .as_array()
        .unwrap_or_else(|| panic!("{top}"));
    assert_eq!(list[0]["id"].as_str().unwrap(), s2, "{top}");
    assert_eq!(list[1]["id"].as_str().unwrap(), s1);
    // Not the hidden album's song for a person who may not see it.
    let top = w
        .get("/rest/getTopSongs?u=bob&p=secret-pass&f=json&artist=Band")
        .await
        .json();
    assert!(!top.to_string().contains("Secret Song"), "{top}");
    let none = w
        .get(&format!("/rest/getTopSongs?{a}&artist=Nobody"))
        .await
        .json();
    assert!(none["topSongs"].get("song").is_none());
    // Plain lyrics from the sidecar `.lrc`.
    let l = w
        .get(&format!("/rest/getLyrics?{a}&artist=Band&title=song%20one"))
        .await
        .json();
    assert_eq!(l["lyrics"]["value"], "World\nHello", "{l}");
    assert_eq!(l["lyrics"]["artist"], "Band");
    let l = w
        .get(&format!("/rest/getLyrics?{a}&title=Nothing"))
        .await
        .json();
    assert!(l["lyrics"].get("value").is_none());
}

#[tokio::test]
async fn similar_songs_use_the_radio_ranking_without_the_seed_and_without_hidden_songs() {
    let w = world();
    // The ranking adds up to 1.5 of noise, and half a shared genre is worth only 1.25. A star of
    // alice (another 1.5) puts "Song Two" first whatever the ids of this run are.
    let j = w.call("alice", &format!("star?id={}", w.song2)).await;
    assert_eq!(j["status"], "ok", "{j}");
    for (call, key) in [
        ("getSimilarSongs", "similarSongs"),
        ("getSimilarSongs2", "similarSongs2"),
    ] {
        let j = w
            .call("alice", &format!("{call}?id={}&count=5", w.song1))
            .await;
        assert_eq!(j["status"], "ok", "{j}");
        let list = names(&j[key]["song"]);
        assert_eq!(list.first().map(String::as_str), Some("Song Two"), "{j}");
        assert!(
            !list.contains(&"Song One".to_owned()),
            "the seed is left out: {j}"
        );
        // bob may not see the hidden album: it never shows up for him.
        let j = w
            .call("bob", &format!("{call}?id={}&count=5", w.song1))
            .await;
        assert_eq!(names(&j[key]["song"]), ["Song Two"], "{j}");
        // An album seed gives its own songs, `count` cuts the list.
        let j = w
            .call("alice", &format!("{call}?id={}&count=1", w.safe))
            .await;
        assert_eq!(j[key]["song"].as_array().unwrap().len(), 1, "{j}");
        let j = w.call("bob", &format!("{call}?id={}", w.secret_song)).await;
        assert_eq!(j["status"], "failed", "hidden seed is not found: {j}");
        assert_eq!(j["error"]["code"], 70);
    }
}

/// The form is read before the sign-in: one that never ends is given up, on the streaming routes too.
#[tokio::test(start_paused = true)]
async fn a_form_that_never_ends_is_given_up() {
    use tower::ServiceExt;
    let w = world();
    for name in ["ping", "stream", "download"] {
        let req = axum::http::Request::post(format!("/rest/{name}"))
            .body(axum::body::Body::from_stream(
                futures_util::stream::pending::<Result<axum::body::Bytes, std::io::Error>>(),
            ))
            .unwrap();
        let limit = std::time::Duration::from_secs(600);
        let answer = tokio::time::timeout(limit, w.app.clone().oneshot(req)).await;
        let status = answer
            .expect("still waiting for the form")
            .unwrap()
            .status();
        assert_eq!(status, 408, "{name}");
    }
}
