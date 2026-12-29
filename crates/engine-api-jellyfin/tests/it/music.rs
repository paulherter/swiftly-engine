//! Music over the Jellyfin routes: the request sequence of Finamp (browse, album tracks, play,
//! mix, favourites) and the typical Kotlin/TypeScript SDK music calls, against a seeded music
//! library with short tagged audio files (ffmpeg when it is installed, plain bytes otherwise).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::{Value, json};

pub(crate) struct Music {
    pub(crate) lib: Id,
    pub(crate) artist: Id,
    pub(crate) album1: Id,
    pub(crate) album2: Id,
    pub(crate) t_flac: Id,
    pub(crate) t_mp3: Id,
    pub(crate) t_m4a: Id,
    pub(crate) flac_bytes: Vec<u8>,
}

fn make_audio(dir: &std::path::Path, name: &str, title: &str, album: &str, track: u32) -> Vec<u8> {
    let path = dir.join(name);
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
        ])
        .args([
            "-metadata",
            &format!("title={title}"),
            "-metadata",
            "artist=Band",
        ])
        .args([
            "-metadata",
            &format!("album={album}"),
            "-metadata",
            &format!("track={track}"),
        ])
        .arg(&path)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        std::fs::write(&path, bytes_of(4000 + track as usize)).unwrap();
    }
    std::fs::read(&path).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn track(
    lib: Id,
    dir: &DirRef,
    parent: usize,
    title: &str,
    n: u32,
    fname: &str,
    container: &str,
    codec: &str,
    size: u64,
) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind: ItemKind::Track,
        parent: Some(ParentRef::InBatch(parent)),
        existing: None,
        logical_key: format!("track:{title}"),
        content_key: format!("track:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: Some(Numbers {
            season: Some(1),
            episode: Some(n),
            ..Numbers::default()
        }),
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![FileUpsert {
            dir: dir.clone(),
            name: fname.into(),
            size,
            mtime_ns: 5,
            created_ms: None,
            inode: None,
            kind: FileKind::Audio,
            part_no: None,
            version_label: None,
            probe_tier: 1,
            media: Some(Tier1Info {
                container: container.into(),
                duration_ms: Some(1000),
                bitrate: Some(128_000),
                streams: vec![StreamRow {
                    idx: 0,
                    kind: Some(StreamKind::Audio),
                    codec: Some(codec.into()),
                    channels: Some(2),
                    is_default: true,
                    ..StreamRow::default()
                }],
                tags: None,
            }),
            existing_file: None,
        }],
    }
}

fn container(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2021),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![],
    }
}

pub(crate) fn seed(w: &World) -> Music {
    let root = w.root.join("music");
    let album_dir = root.join("Band").join("First Album");
    std::fs::create_dir_all(&album_dir).unwrap();
    let flac_bytes = make_audio(&album_dir, "01 Song One.flac", "Song One", "First Album", 1);
    let mp3 = make_audio(&album_dir, "02 Song Two.mp3", "Song Two", "First Album", 2);
    let album2_dir = root.join("Band").join("Second Album");
    std::fs::create_dir_all(&album2_dir).unwrap();
    let m4a = make_audio(&album2_dir, "01 Third.m4a", "Third", "Second Album", 1);
    std::fs::write(
        album_dir.join("01 Song One.lrc"),
        "[ar:Band]\n[00:01.50]Hello\n[00:00.50]World\n",
    )
    .unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let dir = |p: &std::path::Path| {
        let r = DirRef {
            library: lib.id,
            abs_path: p.to_path_buf(),
        };
        DirRepo::upsert(&w.repos, &r, None, 0, 0, 0, 1).unwrap();
        r
    };
    let (d1, d2) = (dir(&album_dir), dir(&album2_dir));
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            container(lib.id, ItemKind::Artist, "Band", None),
            container(
                lib.id,
                ItemKind::Album,
                "First Album",
                Some(ParentRef::InBatch(0)),
            ),
            container(
                lib.id,
                ItemKind::Album,
                "Second Album",
                Some(ParentRef::InBatch(0)),
            ),
            track(
                lib.id,
                &d1,
                1,
                "Song One",
                1,
                "01 Song One.flac",
                "flac",
                "flac",
                flac_bytes.len() as u64,
            ),
            track(
                lib.id,
                &d1,
                1,
                "Song Two",
                2,
                "02 Song Two.mp3",
                "mp3",
                "mp3",
                mp3.len() as u64,
            ),
            track(
                lib.id,
                &d2,
                2,
                "Third",
                1,
                "01 Third.m4a",
                "mov,mp4,m4a,3gp,3g2,mj2",
                "aac",
                m4a.len() as u64,
            ),
        ],
    )
    .unwrap();
    Music {
        lib: lib.id,
        artist: ids[0],
        album1: ids[1],
        album2: ids[2],
        t_flac: ids[3],
        t_mp3: ids[4],
        t_m4a: ids[5],
        flac_bytes,
    }
}

async fn ok(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()
}

#[tokio::test]
async fn finamp_browse_sequence() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let names = |v: &Value| -> Vec<String> {
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Name"].as_str().unwrap().to_owned())
            .collect()
    };

    // The library shows up as a music view.
    let views = ok(&w, &t, "/UserViews").await;
    assert!(
        views["Items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["CollectionType"] == "music")
    );

    // Albums of the library (Finamp's album tab).
    let url = format!(
        "/Items?ParentId={}&IncludeItemTypes=MusicAlbum&Recursive=true&SortBy=SortName&SortOrder=Ascending&Fields=PrimaryImageAspectRatio,SortName,BasicSyncInfo&StartIndex=0&Limit=100&EnableUserData=true",
        m.lib
    );
    let albums = ok(&w, &t, &url).await;
    assert_eq!(albums["TotalRecordCount"], 2);
    assert_eq!(names(&albums), ["First Album", "Second Album"]);
    let a0 = &albums["Items"][0];
    assert_eq!(a0["Type"], "MusicAlbum");
    assert_eq!(a0["AlbumArtist"], "Band");
    assert_eq!(a0["AlbumArtists"][0]["Id"], m.artist.to_string());
    assert_eq!(a0["Artists"][0], "Band");
    assert_eq!(a0["IsFolder"], true);
    assert!(a0["ImageTags"].is_object());

    // Artists (Finamp's artist tab, Symfonium's album artists).
    for p in ["/Artists", "/Artists/AlbumArtists"] {
        let a = ok(&w, &t, &format!("{p}?ParentId={}&SortBy=SortName&Fields=PrimaryImageAspectRatio,SortName&Limit=100&StartIndex=0", m.lib)).await;
        assert_eq!(a["TotalRecordCount"], 1, "{p}");
        assert_eq!(a["Items"][0]["Type"], "MusicArtist");
    }
    let by_name = ok(&w, &t, "/Artists/Band").await;
    assert_eq!(by_name["Id"], m.artist.to_string());
    let missing = w.send(get("/Artists/Nobody").token(&t)).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // Albums of one artist, by ArtistIds and AlbumArtistIds.
    for key in ["ArtistIds", "AlbumArtistIds"] {
        let url = format!(
            "/Items?{key}={}&IncludeItemTypes=MusicAlbum&Recursive=true&SortBy=ProductionYear,PremiereDate,SortName",
            m.artist
        );
        assert_eq!(ok(&w, &t, &url).await["TotalRecordCount"], 2, "{key}");
    }

    // Tracks of an album, in disc and track order, with the music fields.
    let url = format!(
        "/Items?ParentId={}&IncludeItemTypes=Audio&SortBy=ParentIndexNumber,IndexNumber,SortName&Fields=MediaSources,Genres",
        m.album1
    );
    let tracks = ok(&w, &t, &url).await;
    assert_eq!(names(&tracks), ["Song One", "Song Two"]);
    let t0 = &tracks["Items"][0];
    assert_eq!(t0["Type"], "Audio");
    assert_eq!(t0["MediaType"], "Audio");
    assert_eq!(t0["IndexNumber"], 1);
    assert_eq!(t0["ParentIndexNumber"], 1);
    assert_eq!(t0["Album"], "First Album");
    assert_eq!(t0["AlbumId"], m.album1.to_string());
    assert_eq!(t0["AlbumArtist"], "Band");
    assert_eq!(t0["Artists"][0], "Band");
    assert_eq!(t0["ArtistItems"][0]["Name"], "Band");
    assert_eq!(t0["RunTimeTicks"], 10_000_000);
    assert_eq!(t0["ParentId"], m.album1.to_string());
    assert!(t0["MediaSources"][0]["Id"].is_string());
    // The same tracks without a sort still come in album order.
    let plain = ok(
        &w,
        &t,
        &format!("/Items?ParentId={}&IncludeItemTypes=Audio", m.album1),
    )
    .await;
    assert_eq!(names(&plain), ["Song One", "Song Two"]);

    // All songs of the library, and an item detail call.
    let songs = ok(
        &w,
        &t,
        &format!(
            "/Items?ParentId={}&IncludeItemTypes=Audio&Recursive=true&Limit=50",
            m.lib
        ),
    )
    .await;
    assert_eq!(songs["TotalRecordCount"], 3);
    let one = ok(&w, &t, &format!("/Items/{}", m.t_flac)).await;
    assert_eq!(one["Album"], "First Album");
    assert_eq!(one["MediaSources"][0]["Container"], "flac");

    // Genres, mixes and lyrics.
    let genres = ok(
        &w,
        &t,
        "/MusicGenres?SortBy=SortName&Fields=PrimaryImageAspectRatio",
    )
    .await;
    assert_eq!(genres["TotalRecordCount"], 0);
    assert!(genres["Items"].is_array());
    let mix = ok(
        &w,
        &t,
        &format!("/Items/{}/InstantMix?Limit=10&UserId={}", m.t_mp3, w.alice),
    )
    .await;
    assert_eq!(mix["Items"][0]["Id"], m.t_mp3.to_string());
    assert_eq!(mix["TotalRecordCount"], 3);
    for p in [
        format!("/Artists/{}/InstantMix", m.artist),
        format!("/Albums/{}/InstantMix", m.album2),
        format!("/Artists/InstantMix?id={}", m.artist),
    ] {
        let r = ok(&w, &t, &p).await;
        assert!(r["TotalRecordCount"].as_i64().unwrap() >= 1, "{p}");
    }
    let lyr = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_flac)).await;
    assert_eq!(lyr["Lyrics"][0]["Text"], "World");
    assert_eq!(lyr["Lyrics"][0]["Start"], 5_000_000);
    assert_eq!(lyr["Lyrics"][1]["Start"], 15_000_000);
    let none = w
        .send(get(&format!("/Audio/{}/Lyrics", m.t_mp3)).token(&t))
        .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);

    // Playlists the server has none of: an empty page, not every item.
    let pl = ok(&w, &t, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    assert_eq!(pl["TotalRecordCount"], 0);

    // Favourites and play counts on audio.
    let fav = w
        .send(
            get(&format!("/UserFavoriteItems/{}", m.t_m4a))
                .method(Method::POST)
                .token(&t),
        )
        .await;
    assert!(fav.status.is_success());
    let favs = ok(
        &w,
        &t,
        &format!(
            "/Items?ParentId={}&IncludeItemTypes=Audio&Recursive=true&Filters=IsFavorite",
            m.lib
        ),
    )
    .await;
    assert_eq!(names(&favs), ["Third"]);
    assert_eq!(favs["Items"][0]["UserData"]["IsFavorite"], true);
    let played = w
        .send(
            get(&format!("/UserPlayedItems/{}", m.t_flac))
                .method(Method::POST)
                .token(&t),
        )
        .await;
    assert!(played.status.is_success());
    assert_eq!(
        ok(&w, &t, &format!("/Items/{}", m.t_flac)).await["UserData"]["Played"],
        true
    );
}

#[tokio::test]
async fn universal_streams_audio_with_ranges() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let q = "UserId=x&DeviceId=dev-1&MaxStreamingBitrate=140000000&Container=opus,mp3,aac,m4a,flac,webma,webm,wav,ogg&TranscodingContainer=mp3&TranscodingProtocol=http&AudioCodec=mp3,aac,flac&StartTimeTicks=0&EnableRedirection=true";
    // The file already fits: direct bytes, the right type, Range and HEAD.
    let r = w
        .send(get(&format!("/Audio/{}/universal?{q}", m.t_flac)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "audio/flac");
    assert_eq!(r.headers["accept-ranges"], "bytes");
    assert_eq!(r.body, m.flac_bytes);
    let part = w
        .send(
            get(&format!("/Audio/{}/universal?{q}", m.t_flac))
                .header("range", "bytes=10-19")
                .token(&t),
        )
        .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.body, m.flac_bytes[10..20]);
    assert!(
        part.headers["content-range"]
            .to_str()
            .unwrap()
            .starts_with("bytes 10-19/")
    );
    let head = w
        .send(
            get(&format!("/Audio/{}/universal?{q}", m.t_flac))
                .method(Method::HEAD)
                .token(&t),
        )
        .await;
    assert_eq!(head.status, StatusCode::OK);
    // mp3 and m4a files too, and the plain stream routes.
    let r = w
        .send(get(&format!("/Audio/{}/universal?{q}", m.t_mp3)).token(&t))
        .await;
    assert_eq!(r.headers["content-type"], "audio/mpeg");
    let r = w
        .send(get(&format!("/Audio/{}/universal?{q}", m.t_m4a)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "audio/mp4");
    for p in [
        format!("/Audio/{}/stream?static=true", m.t_flac),
        format!("/Audio/{}/stream.flac?static=true", m.t_flac),
    ] {
        let r = w.send(get(&p).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{p}");
        assert_eq!(r.body, m.flac_bytes);
    }
    // A client that takes only opus needs a transcode: without a transcoder in this world the original
    // comes, whatever the video switch says.
    let r = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=opus&AudioCodec=opus&TranscodingContainer=opus",
                m.t_flac
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, m.flac_bytes);
    // Not a track.
    let r = w
        .send(get(&format!("/Audio/{}/universal", m.album1)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // PlaybackInfo of a track (Finamp asks before it plays).
    let pi = w
        .send(
            get(&format!(
                "/Items/{}/PlaybackInfo?UserId={}",
                m.t_flac, w.alice
            ))
            .method(Method::POST)
            .token(&t)
            .json(serde_json::json!({})),
        )
        .await;
    assert_eq!(pi.status, StatusCode::OK);
    assert!(
        pi.json()["MediaSources"][0]["SupportsDirectPlay"]
            .as_bool()
            .unwrap()
    );
}

/// The server's video switch on. Sound converts either way (`sound.rs` has it off).
pub(crate) fn transcoding_on(w: &World) {
    engine_domain::SettingRepo::set(&w.repos, "transcoding.enabled", json!(true), 1).unwrap();
}

pub(crate) fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok()
    })
}

#[tokio::test]
async fn audio_hls_playlist_and_segments_play() {
    if !have_ffmpeg() {
        return;
    }
    use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
    let root = std::env::temp_dir().join(format!("engine-music-hls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(mgr));
    transcoding_on(&w);
    let m = seed(&w);
    let t = w.login("alice").await;
    for id in [m.t_flac, m.t_mp3, m.t_m4a] {
        let r = w
            .send(
                get(&format!(
                    "/Audio/{id}/main.m3u8?PlaySessionId=ps-a&AudioCodec=aac"
                ))
                .token(&t),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "main.m3u8 {id}");
        let body = String::from_utf8(r.body.to_vec()).unwrap();
        let segs: Vec<&str> = body.lines().filter(|l| l.contains("hls1/")).collect();
        assert!(!segs.is_empty(), "{body}");
        // Init segment plus the first two media segments, as the playlist lists them.
        for (n, line) in segs.iter().take(3).enumerate() {
            let uri = line
                .trim_start_matches("#EXT-X-MAP:URI=\"")
                .trim_end_matches('"');
            let r = w.send(get(&format!("/Audio/{id}/{uri}")).token(&t)).await;
            assert_eq!(
                r.status,
                StatusCode::OK,
                "{uri}: {}",
                String::from_utf8_lossy(&r.body)
            );
            assert!(!r.body.is_empty(), "{uri} empty");
            if n == 0 {
                let p = root.join(format!("init-{id}.mp4"));
                std::fs::write(&p, &r.body).unwrap();
                let out = std::process::Command::new("ffprobe")
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "stream=codec_type",
                        "-of",
                        "csv=p=0",
                    ])
                    .arg(&p)
                    .output()
                    .unwrap();
                assert!(
                    String::from_utf8_lossy(&out.stdout).contains("audio"),
                    "{uri}"
                );
            }
        }
    }
}

/// The Kotlin SDK needs these fields on music items too (Finamp is Dart, Findroid/Symfonium are not).
#[tokio::test]
async fn music_items_carry_the_fields_the_kotlin_sdk_requires() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let fields = "Fields=MediaSources,MediaStreams,Chapters,People,Genres";
    for id in [m.t_flac, m.t_mp3, m.t_m4a, m.album1, m.artist] {
        let item = ok(&w, &t, &format!("/Items/{id}?{fields}")).await;
        common::sdk::require_item(&item, "music item");
    }
    let page = ok(
        &w,
        &t,
        &format!(
            "/Items?ParentId={}&Recursive=true&{fields}&EnableUserData=true",
            m.lib
        ),
    )
    .await;
    common::sdk::require_page(&page, "music Items");
}

#[tokio::test]
async fn album_runtime_is_the_sum_of_its_tracks() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    // Two tracks of 1 s and one of 1 s: ticks are 100 ns units.
    let one = ok(&w, &t, &format!("/Items/{}", m.album1)).await;
    assert_eq!(one["RunTimeTicks"], 20_000_000);
    let list = ok(
        &w,
        &t,
        "/Items?IncludeItemTypes=MusicAlbum&Recursive=true&Fields=ChildCount",
    )
    .await;
    let mut ticks: Vec<i64> = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["RunTimeTicks"].as_i64().unwrap())
        .collect();
    ticks.sort();
    assert_eq!(ticks, vec![10_000_000, 20_000_000]);
    let by_user = ok(&w, &t, &format!("/Users/{}/Items/{}", w.alice, m.album2)).await;
    assert_eq!(by_user["RunTimeTicks"], 10_000_000);
}

fn cover(owner: Id, tag: &str, n: u8) -> ImageRow {
    // The file must exist: a row without its file advertises no tag.
    let file = std::env::temp_dir().join("engine-capi-music-cover.jpg");
    std::fs::write(&file, [0xff, 0xd8, 0xff, 0xd9]).unwrap();
    ImageRow {
        id: Id::from_bytes([n; 16]),
        owner: ImageOwner::Item,
        owner_id: owner,
        kind: "primary".into(),
        idx: 0,
        source: "embedded".into(),
        path: file.to_string_lossy().into_owned(),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: tag.into(),
        fetched_at: 1,
    }
}

/// Embedded art lives on the track; the album without folder art shows the cover of its first
/// track that has one, and every track names it as its album picture.
#[tokio::test]
async fn album_without_folder_art_borrows_the_embedded_cover_of_a_track() {
    let w = world();
    let m = seed(&w);
    ImageRepo::set(&w.repos, cover(m.t_mp3, "cov-mp3", 71)).unwrap();
    let t = w.login("alice").await;
    let album = ok(&w, &t, &format!("/Items/{}", m.album1)).await;
    assert_eq!(album["ImageTags"]["Primary"], "cov-mp3");
    let t_flac = ok(&w, &t, &format!("/Items/{}", m.t_flac)).await;
    assert!(t_flac["ImageTags"].get("Primary").is_none());
    assert_eq!(t_flac["AlbumPrimaryImageTag"], "cov-mp3");
    let t_mp3 = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    assert_eq!(t_mp3["ImageTags"]["Primary"], "cov-mp3");
    let other = ok(&w, &t, &format!("/Items/{}", m.album2)).await;
    assert!(other["ImageTags"].get("Primary").is_none());
    // Folder art of the album wins over the embedded picture.
    ImageRepo::set(&w.repos, cover(m.album1, "folder", 72)).unwrap();
    let album = ok(&w, &t, &format!("/Items/{}", m.album1)).await;
    assert_eq!(album["ImageTags"]["Primary"], "folder");
    let t_flac = ok(&w, &t, &format!("/Items/{}", m.t_flac)).await;
    assert_eq!(t_flac["AlbumPrimaryImageTag"], "folder");
}

#[tokio::test]
async fn suggestions_include_music_albums_and_tracks() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let v = ok(&w, &t, "/Items/Suggestions?MediaType=Audio&Limit=10").await;
    let types: Vec<&str> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"MusicAlbum"), "{types:?}");
    assert!(types.contains(&"Audio"), "{types:?}");
    let v = ok(&w, &t, "/Items/Suggestions?Type=MusicAlbum").await;
    assert_eq!(v["Items"].as_array().unwrap().len(), 2);
    let _ = m;
}

/// Jumping into the middle of a track over HLS: the segment far into the track is asked for
/// first, with no earlier segment fetched, and carries the audio of that position. Also the
/// `universal` route answers with the HLS playlist when the client asks for that protocol.
#[tokio::test]
async fn audio_hls_far_segment_is_served_first_and_universal_answers_hls() {
    if !have_ffmpeg() {
        return;
    }
    use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
    let root = std::env::temp_dir().join(format!("engine-music-hlsseek-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(mgr));
    transcoding_on(&w);
    let m = seed(&w);
    // The mp3 becomes a 90 s sine; the item keeps its 1 s probe data, so the playlist is read from
    // the real file.
    let path = w.root.join("music/Band/First Album/02 Song Two.mp3");
    let ok_ff = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=90",
        ])
        .arg(&path)
        .status()
        .unwrap()
        .success();
    assert!(ok_ff);
    let t = w.login("alice").await;
    let id = m.t_mp3;
    // universal + hls: master playlist that points at main.m3u8.
    let r = w
        .send(
            get(&format!(
                "/Audio/{id}/universal?Container=ogg&AudioCodec=aac&TranscodingProtocol=hls&PlaySessionId=ps-seek&StartTimeTicks=300000000"
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "application/vnd.apple.mpegurl");
    let master = String::from_utf8(r.body.to_vec()).unwrap();
    assert!(master.contains("main.m3u8?"), "{master}");
    let main_uri = master.lines().find(|l| l.starts_with("main.m3u8")).unwrap();
    let r = w
        .send(get(&format!("/Audio/{id}/{main_uri}")).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let body = String::from_utf8(r.body.to_vec()).unwrap();
    let segs: Vec<(f64, &str)> = body
        .lines()
        .zip(body.lines().skip(1))
        .filter(|(a, b)| a.starts_with("#EXTINF:") && b.contains("hls1/"))
        .map(|(a, b)| {
            (
                a.trim_start_matches("#EXTINF:")
                    .trim_end_matches(',')
                    .parse()
                    .unwrap(),
                b,
            )
        })
        .collect();
    assert!(segs.len() >= 10, "{body}");
    let total: f64 = segs.iter().map(|s| s.0).sum();
    assert!(
        (total - 90.0).abs() < 2.0,
        "playlist covers the track: {total}"
    );
    // Jump to the segment that starts at about 60 s without fetching anything before it.
    let mut at = 0.0;
    let mut pick = 0;
    for (i, s) in segs.iter().enumerate() {
        if at >= 60.0 {
            pick = i;
            break;
        }
        at += s.0;
    }
    assert!(pick > 3);
    let init = body
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\""))
        .unwrap()
        .trim_end_matches('"');
    let fetch = |uri: String| {
        let (w, t) = (&w, t.clone());
        async move {
            let r = w.send(get(&format!("/Audio/{id}/{uri}")).token(&t)).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            r.body.to_vec()
        }
    };
    let init_bytes = fetch(init.to_owned()).await;
    let seg_bytes = fetch(segs[pick].1.to_owned()).await;
    assert!(!seg_bytes.is_empty());
    let p = root.join("seek.mp4");
    let mut all = init_bytes;
    all.extend(seg_bytes);
    std::fs::write(&p, &all).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "packet=pts_time",
            "-select_streams",
            "a:0",
            "-of",
            "csv=p=0",
            "-read_intervals",
            "%+#1",
        ])
        .arg(&p)
        .output()
        .unwrap();
    let first: f64 = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("0")
        .trim()
        .parse()
        .unwrap_or(-1.0);
    assert!(
        (first - at).abs() < 1.5,
        "segment {pick} starts at {first}, the playlist says {at}"
    );
}

/// Seeking around a long track over HLS, the way a player does: forward, back, forward again, with
/// no segment fetched in between. Every segment carries the audio of the position the playlist names.
#[tokio::test]
async fn audio_hls_seeks_forward_and_back_land_on_the_playlist_time() {
    if !have_ffmpeg() {
        return;
    }
    use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
    let root = std::env::temp_dir().join(format!("engine-music-hlsseq-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(mgr));
    transcoding_on(&w);
    let m = seed(&w);
    let path = w.root.join("music/Band/First Album/02 Song Two.mp3");
    let ok_ff = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=300",
        ])
        .arg(&path)
        .status()
        .unwrap()
        .success();
    assert!(ok_ff);
    let t = w.login("alice").await;
    let id = m.t_mp3;
    let r = w
        .send(
            get(&format!(
                "/Audio/{id}/universal?Container=ogg&AudioCodec=aac&TranscodingProtocol=hls&PlaySessionId=ps-seq"
            ))
            .token(&t),
        )
        .await;
    let master = String::from_utf8(r.body.to_vec()).unwrap();
    let main_uri = master.lines().find(|l| l.starts_with("main.m3u8")).unwrap();
    let r = w
        .send(get(&format!("/Audio/{id}/{main_uri}")).token(&t))
        .await;
    let body = String::from_utf8(r.body.to_vec()).unwrap();
    let mut starts = Vec::new();
    let mut uris = Vec::new();
    let mut at = 0.0;
    for (a, b) in body.lines().zip(body.lines().skip(1)) {
        if a.starts_with("#EXTINF:") && b.contains("hls1/") {
            starts.push(at);
            at += a
                .trim_start_matches("#EXTINF:")
                .trim_end_matches(',')
                .parse::<f64>()
                .unwrap();
            uris.push(b.to_owned());
        }
    }
    let init = body
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\""))
        .unwrap()
        .trim_end_matches('"')
        .to_owned();
    let n = uris.len();
    assert!(n >= 40, "{n}");
    let first_pts = |bytes: Vec<u8>, init: &[u8], tag: usize| {
        let p = root.join(format!("seq{tag}.mp4"));
        let mut all = init.to_vec();
        all.extend(bytes);
        std::fs::write(&p, &all).unwrap();
        let out = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "packet=pts_time",
                "-select_streams",
                "a:0",
                "-of",
                "csv=p=0",
                "-read_intervals",
                "%+#1",
            ])
            .arg(&p)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("-1")
            .trim()
            .parse::<f64>()
            .unwrap_or(-1.0)
    };
    let init_bytes = {
        let r = w.send(get(&format!("/Audio/{id}/{init}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK);
        r.body.to_vec()
    };
    // Forward to the middle, back near the start, forward to the end, back to the middle.
    for (k, i) in [n / 2, 2, n - 2, n / 2 + 3, 0, n - 1]
        .into_iter()
        .enumerate()
    {
        let r = w
            .send(get(&format!("/Audio/{id}/{}", uris[i])).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "segment {i} (step {k})");
        let first = first_pts(r.body.to_vec(), &init_bytes, k);
        assert!(
            (first - starts[i]).abs() < 1.5,
            "step {k}: segment {i} starts at {first}, the playlist says {}",
            starts[i]
        );
    }
}

/// A playlist file of the library (`.m3u`, stored by the scan) is a playlist for every person
/// with access to that library: listed, its tracks in file order, and read-only. Somebody
/// without access to the library does not see it.
#[tokio::test]
async fn library_playlist_files_are_read_only_playlists_for_whoever_sees_the_library() {
    let w = world();
    let m = seed(&w);
    ItemRepo::set_tree_playlists(
        &w.repos,
        m.lib,
        vec![TreePlaylist {
            rel_path: "Lists/Road.m3u".into(),
            name: "Road".into(),
            tracks: vec![m.t_mp3, m.t_flac],
            missing: 1,
        }],
        false,
        1,
    )
    .unwrap();
    let t = w.login("alice").await;
    let list = ok(&w, &t, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    assert_eq!(list["TotalRecordCount"], 1);
    let p = &list["Items"][0];
    assert_eq!(p["Name"], "Road");
    assert_eq!(p["Type"], "Playlist");
    assert_eq!(p["ChildCount"], 2);
    assert_eq!(p["CanDelete"], false);
    let id = p["Id"].as_str().unwrap().to_owned();
    let items = ok(&w, &t, &format!("/Playlists/{id}/Items")).await;
    let titles: Vec<&str> = items["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Song Two", "Song One"]);
    let again = ok(&w, &t, &format!("/Items?ParentId={id}")).await;
    assert_eq!(again["TotalRecordCount"], 2);
    let rename = get(&format!("/Playlists/{id}"))
        .method(Method::POST)
        .token(&t)
        .json(json!({"Name": "x"}));
    assert_eq!(w.send(rename).await.status, StatusCode::FORBIDDEN);
    let add = get(&format!("/Playlists/{id}/Items?ids={}", m.t_m4a))
        .method(Method::POST)
        .token(&t);
    assert_eq!(w.send(add).await.status, StatusCode::FORBIDDEN);
    let del = get(&format!("/Playlists/{id}/Items?entryIds={}", m.t_m4a))
        .method(Method::DELETE)
        .token(&t);
    assert_eq!(w.send(del).await.status, StatusCode::FORBIDDEN);
    // Bob may see the movies library only: no list, and the id answers 404.
    let bob = w.login("bob").await;
    let none = ok(&w, &bob, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    assert_eq!(none["TotalRecordCount"], 0);
    let r = w
        .send(get(&format!("/Playlists/{id}/Items")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// A person named only on a track is listed under `/Artists` (and has a page and a mix) but not
/// under `/Artists/AlbumArtists`; the track's `ArtistItems` carries that person's id.
#[tokio::test]
async fn guest_artist_is_listed_under_artists_but_not_album_artists() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let names = |v: &Value| -> Vec<String> {
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Name"].as_str().unwrap().to_owned())
            .collect()
    };
    // Nobody but the album artist yet: both lists are the same.
    let plain = ok(&w, &t, "/Artists?Recursive=true").await;
    assert_eq!(names(&plain), ["Band"]);
    let row = ItemRepo::by_id(&w.repos, m.t_mp3).unwrap().unwrap();
    FileRepo::set_probe(
        &w.repos,
        row.files[0].id,
        Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(1000),
            bitrate: Some(128_000),
            streams: vec![StreamRow {
                idx: 0,
                kind: Some(StreamKind::Audio),
                codec: Some("mp3".into()),
                ..StreamRow::default()
            }],
            tags: Some(MusicTags {
                artist: Some("Guest Singer".into()),
                ..MusicTags::default()
            }),
        },
    )
    .unwrap();
    let all = ok(&w, &t, "/Artists").await;
    assert_eq!(names(&all), ["Band", "Guest Singer"]);
    assert_eq!(all["TotalRecordCount"], 2);
    let paged = ok(&w, &t, "/Artists?StartIndex=1&Limit=1&SortOrder=Descending").await;
    assert_eq!(names(&paged), ["Band"]);
    let found = ok(&w, &t, "/Artists?SearchTerm=guest").await;
    assert_eq!(names(&found), ["Guest Singer"]);
    let album_artists = ok(&w, &t, "/Artists/AlbumArtists").await;
    assert_eq!(names(&album_artists), ["Band"]);
    let one = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    let id = one["ArtistItems"][0]["Id"].as_str().unwrap().to_owned();
    assert_eq!(one["ArtistItems"][0]["Name"], "Guest Singer");
    assert_eq!(one["AlbumArtists"][0]["Name"], "Band");
    let page = ok(&w, &t, &format!("/Artists/{id}")).await;
    assert_eq!(page["Name"], "Guest Singer");
    assert_eq!(page["Type"], "MusicArtist");
    assert_eq!(
        ok(&w, &t, "/Artists/Guest%20Singer").await["Id"],
        id.as_str()
    );
    // The page by its id, as Finamp opens it: the songs naming the guest, the albums those are on.
    let page = ok(&w, &t, &format!("/Items/{id}")).await;
    assert_eq!(
        (&page["Name"], &page["Id"]),
        (&json!("Guest Singer"), &json!(id))
    );
    for key in ["ArtistIds", "ContributingArtistIds"] {
        for (kind, want) in [("Audio", "Song Two"), ("MusicAlbum", "First Album")] {
            let uri = format!("/Items?{key}={id}&IncludeItemTypes={kind}&Recursive=true");
            assert_eq!(names(&ok(&w, &t, &uri).await), [want], "{uri}");
        }
    }
    let r = w
        .send(get(&format!("/Items/{}", Id::from_bytes([0x55; 16]))).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Bob has no music library: the guest does not exist.
    let bob = w.login("bob").await;
    let r = w.send(get(&format!("/Items/{id}")).token(&bob)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // The mix is ranked around the guest's tracks; it holds them.
    let mix = ok(&w, &t, &format!("/Items/{id}/InstantMix")).await;
    assert!(names(&mix).contains(&"Song Two".to_owned()));
}

/// Tags the scan read from the file: embedded lyrics answer `/Audio/{id}/Lyrics` (a `.lrc` next to
/// the file still wins), and the artist tag of a track shows as its `Artists`.
#[tokio::test]
async fn embedded_lyrics_and_the_track_artist_come_from_the_stored_tags() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let row = ItemRepo::by_id(&w.repos, m.t_mp3).unwrap().unwrap();
    let before = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    assert_eq!(before["Artists"][0], "Band");
    FileRepo::set_probe(
        &w.repos,
        row.files[0].id,
        Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(1000),
            bitrate: Some(128_000),
            streams: vec![StreamRow {
                idx: 0,
                kind: Some(StreamKind::Audio),
                codec: Some("mp3".into()),
                ..StreamRow::default()
            }],
            tags: Some(MusicTags {
                artist: Some("Guest Singer".into()),
                lyrics: Some("[00:02.00]Second\n[00:01.00]First".into()),
                ..MusicTags::default()
            }),
        },
    )
    .unwrap();
    let lyr = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_mp3)).await;
    assert_eq!(lyr["Lyrics"][0]["Text"], "First");
    assert_eq!(lyr["Lyrics"][1]["Start"], 20_000_000);
    let one = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    assert_eq!(one["Artists"][0], "Guest Singer");
    assert_eq!(one["AlbumArtist"], "Band");
    // The sidecar file of the first track beats whatever its tags hold.
    let flac = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_flac)).await;
    assert_eq!(flac["Lyrics"][0]["Text"], "World");
    // The same artist as the album artist adds nothing.
    let same = ok(&w, &t, &format!("/Items/{}", m.t_m4a)).await;
    assert_eq!(same["Artists"][0], "Band");
}

/// Jellyfin groups new tracks into their album for `/Items/Latest` on a music library (what
/// Streamyfin asks with `IncludeItemTypes=Audio`): albums with their cover, never the artist.
#[tokio::test]
async fn latest_audio_in_a_music_library_lists_albums_with_their_cover() {
    let w = world();
    let m = seed(&w);
    ImageRepo::set(&w.repos, cover(m.t_mp3, "cov-mp3", 71)).unwrap();
    let t = w.login("alice").await;
    let uid = ok(&w, &t, "/Users/Me").await["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    for q in [
        format!("IncludeItemTypes=Audio&Limit=20&ParentId={}", m.lib),
        format!("Limit=20&ParentId={}", m.lib),
    ] {
        let v = ok(&w, &t, &format!("/Users/{uid}/Items/Latest?{q}")).await;
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 2, "{v}");
        assert!(a.iter().all(|i| i["Type"] == "MusicAlbum"), "{v}");
        let first = a.iter().find(|i| i["Id"] == m.album1.to_string()).unwrap();
        assert_eq!(first["ImageTags"]["Primary"], "cov-mp3");
    }
    let v = ok(
        &w,
        &t,
        &format!(
            "/Users/{uid}/Items/Latest?GroupItems=false&ParentId={}",
            m.lib
        ),
    )
    .await;
    assert_eq!(v.as_array().unwrap().len(), 3, "{v}");
    assert!(v.as_array().unwrap().iter().all(|i| i["Type"] == "Audio"));
}

#[tokio::test]
async fn short_song_keeps_no_resume_point_even_after_stopped() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let uid = ok(&w, &t, "/Users/Me").await["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    let send = |uri: &'static str, ticks: i64| {
        let (w, t) = (&w, &t);
        async move {
            let r = w
                .send(
                    get(uri)
                        .method(Method::POST)
                        .token(t)
                        .json(serde_json::json!({"ItemId": m.t_flac, "PositionTicks": ticks})),
                )
                .await;
            assert_eq!(r.status, StatusCode::NO_CONTENT, "{uri}");
        }
    };
    let item = || async { ok(&w, &t, &format!("/Users/{uid}/Items/{}", m.t_flac)).await };
    let resume_ids = || async {
        let v = ok(&w, &t, &format!("/UserItems/Resume?userId={uid}")).await;
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    // mid-song progress: no resume point, not in Continue
    send("/Sessions/Playing", 0).await;
    send("/Sessions/Playing/Progress", 3_000_000).await;
    let v = item().await;
    assert_eq!(v["UserData"]["PlaybackPositionTicks"], 0, "{v}");
    assert!(!resume_ids().await.contains(&m.t_flac.to_string()));
    // finished, then a late progress report (Feishin)
    send("/Sessions/Playing/Stopped", 10_000_000).await;
    send("/Sessions/Playing/Progress", 6_270_000).await;
    let v = item().await;
    assert_eq!(v["UserData"]["PlaybackPositionTicks"], 0, "{v}");
    assert_eq!(v["UserData"]["Played"], true, "{v}");
    assert!(!resume_ids().await.contains(&m.t_flac.to_string()));
}

/// The shape of Jellyfin 10.10 (`LyricsController.GetLyrics`, `LrcLyricParser`,
/// `TxtLyricParser`, `LyricDto`): `404` without lyrics; `Lyrics[{Text, Start?}]` with `Start`
/// in ticks and in time order, untimed lines of a synced text dropped, text trimmed; plain text
/// one line per line without `Start`; `Metadata` is `{}` (Jellyfin's `LyricMetadata` is a fresh
/// object whose null fields the serializer leaves out). `HasLyrics` is on every Audio DTO, never
/// on an album, from the flag the scan stored. Read from the Jellyfin source, not from a
/// captured container answer.
#[tokio::test]
async fn lyrics_match_the_jellyfin_shape_and_has_lyrics_follows_the_scan_flag() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    // Sidecar LRC: meta tags and an untimed line are not lines; the rest is sorted.
    std::fs::write(
        w.root.join("music/Band/First Album/01 Song One.lrc"),
        "\u{feff}[ar:Band]\r\n[ti:Song One]\r\nIntro words\r\n[00:01.50] Hello \r\n[00:00.50]World\r\n",
    )
    .unwrap();
    let side = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_flac)).await;
    assert_eq!(side["Metadata"], json!({}));
    assert_eq!(
        side["Lyrics"],
        json!([
            {"Text": "World", "Start": 5_000_000},
            {"Text": "Hello", "Start": 15_000_000}
        ])
    );
    // Nothing anywhere: 404, and the DTO says so.
    let none = w
        .send(get(&format!("/Audio/{}/Lyrics", m.t_mp3)).token(&t))
        .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    assert_eq!(
        ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await["HasLyrics"],
        false
    );
    // Embedded synced (ID3 SYLT stored as LRC lines) and embedded plain (USLT, Vorbis, ©lyr).
    let probe = |lyrics: &str| Tier1Info {
        container: "mp3".into(),
        duration_ms: Some(1000),
        bitrate: Some(128_000),
        streams: vec![StreamRow {
            idx: 0,
            kind: Some(StreamKind::Audio),
            codec: Some("mp3".into()),
            ..StreamRow::default()
        }],
        tags: Some(MusicTags {
            lyrics: Some(lyrics.into()),
            ..MusicTags::default()
        }),
    };
    let file_of = |id: Id| ItemRepo::by_id(&w.repos, id).unwrap().unwrap().files[0].id;
    FileRepo::set_probe(
        &w.repos,
        file_of(m.t_mp3),
        probe("[00:02.00]Second\n[00:01.00]First"),
    )
    .unwrap();
    let synced = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_mp3)).await;
    assert_eq!(
        synced["Lyrics"],
        json!([
            {"Text": "First", "Start": 10_000_000},
            {"Text": "Second", "Start": 20_000_000}
        ])
    );
    FileRepo::set_probe(&w.repos, file_of(m.t_m4a), probe("Line one\n\nLine two\n")).unwrap();
    let plain = ok(&w, &t, &format!("/Audio/{}/Lyrics", m.t_m4a)).await;
    assert_eq!(plain["Metadata"], json!({}));
    assert_eq!(
        plain["Lyrics"],
        json!([{"Text": "Line one"}, {"Text": "Line two"}])
    );
    // `HasLyrics`: what the scan stored, on every Audio DTO of a list, never on the album.
    ItemRepo::set_has_lyrics(&w.repos, m.t_flac, true).unwrap();
    ItemRepo::set_has_lyrics(&w.repos, m.t_mp3, true).unwrap();
    let list = ok(
        &w,
        &t,
        &format!("/Items?ParentId={}&IncludeItemTypes=Audio", m.album1),
    )
    .await;
    let flags: Vec<(String, Value)> = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["Name"].as_str().unwrap().to_owned(),
                i["HasLyrics"].clone(),
            )
        })
        .collect();
    assert_eq!(
        flags,
        [
            ("Song One".to_owned(), json!(true)),
            ("Song Two".to_owned(), json!(true))
        ]
    );
    assert_eq!(
        ok(&w, &t, &format!("/Items/{}", m.t_m4a)).await["HasLyrics"],
        false
    );
    assert!(
        ok(&w, &t, &format!("/Items/{}", m.album1))
            .await
            .get("HasLyrics")
            .is_none()
    );
    ItemRepo::set_has_lyrics(&w.repos, m.t_mp3, false).unwrap();
    assert_eq!(
        ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await["HasLyrics"],
        false
    );
}

/// ReplayGain from the file tags reaches the item DTO: a track shows its own gain, an album the album gain; a file without tags shows neither (no `null`).
#[tokio::test]
async fn replaygain_tags_reach_the_dto() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let set = |item: Id, gain: Option<Gain>| {
        let row = ItemRepo::by_id(&w.repos, item).unwrap().unwrap();
        FileRepo::set_probe(
            &w.repos,
            row.files[0].id,
            Tier1Info {
                container: "flac".into(),
                duration_ms: Some(1000),
                bitrate: Some(128_000),
                streams: vec![StreamRow {
                    idx: 0,
                    kind: Some(StreamKind::Audio),
                    codec: Some("flac".into()),
                    ..StreamRow::default()
                }],
                tags: Some(MusicTags {
                    artist: Some("Band".into()),
                    gain,
                    ..MusicTags::default()
                }),
            },
        )
        .unwrap();
    };
    // A flac with REPLAYGAIN_* (both gains), an mp3 with the album gain only, an m4a with none.
    set(
        m.t_flac,
        Some(Gain {
            track_db: Some(-6.5),
            album_db: Some(-5.0),
            track_peak: Some(0.9),
            album_peak: Some(1.0),
        }),
    );
    set(
        m.t_mp3,
        Some(Gain {
            album_db: Some(-5.0),
            ..Gain::default()
        }),
    );
    set(m.t_m4a, None);
    let flac = ok(&w, &t, &format!("/Items/{}", m.t_flac)).await;
    assert_eq!(flac["NormalizationGain"], -6.5, "{flac}");
    let mp3 = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    assert!(
        mp3.get("NormalizationGain").is_none() && mp3.get("LUFS").is_none(),
        "{mp3}"
    );
    let m4a = ok(&w, &t, &format!("/Items/{}", m.t_m4a)).await;
    assert!(
        m4a.get("NormalizationGain").is_none() && m4a.get("LUFS").is_none(),
        "{m4a}"
    );
    // The album item (what Swiftly Music reads for album gain) carries the album gain; the other
    // album has no tagged track.
    let album = ok(&w, &t, &format!("/Items/{}", m.album1)).await;
    assert_eq!(album["NormalizationGain"], -5.0, "{album}");
    let other = ok(&w, &t, &format!("/Items/{}", m.album2)).await;
    assert!(other.get("NormalizationGain").is_none(), "{other}");
}

/// Gapless needs exact lengths: the length the client reads (`RunTimeTicks` of the item and of its
/// source) is the file's own duration to the millisecond, and `Size` is the byte size on disk, for
/// mp3, m4a and flac. (Needs ffmpeg/ffprobe; skipped without them.)
#[tokio::test]
async fn durations_and_sizes_are_the_files_own() {
    if !have_ffmpeg() {
        return;
    }
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    for (item, rel) in [
        (m.t_flac, "music/Band/First Album/01 Song One.flac"),
        (m.t_mp3, "music/Band/First Album/02 Song Two.mp3"),
        (m.t_m4a, "music/Band/Second Album/01 Third.m4a"),
    ] {
        let path = w.root.join(rel);
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-print_format", "json", "-show_format"])
            .arg(&path)
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let secs: f64 = v["format"]["duration"].as_str().unwrap().parse().unwrap();
        let ms = (secs * 1000.0).round() as i64;
        let size = std::fs::metadata(&path).unwrap().len();
        let row = ItemRepo::by_id(&w.repos, item).unwrap().unwrap();
        FileRepo::set_probe(
            &w.repos,
            row.files[0].id,
            Tier1Info {
                container: "x".into(),
                duration_ms: Some(ms),
                bitrate: None,
                streams: vec![],
                tags: None,
            },
        )
        .unwrap();
        let dto = ok(&w, &t, &format!("/Items/{item}")).await;
        let ticks = dto["RunTimeTicks"].as_i64().unwrap();
        // One tick is 100 ns: the item length is the probed millisecond count, never rounded to
        // whole seconds.
        assert_eq!(ticks, ms * 10_000, "{rel}");
        assert!(
            (ticks as f64 / 1e7 - secs).abs() < 0.001,
            "{rel}: {ticks} vs {secs}"
        );
        assert_eq!(
            dto["MediaSources"][0]["RunTimeTicks"].as_i64().unwrap(),
            ticks,
            "{rel}"
        );
        assert_eq!(
            dto["MediaSources"][0]["Size"].as_u64().unwrap(),
            size,
            "{rel}"
        );
    }
}

fn set_artist_tag(w: &World, item: Id, artist: &str) {
    let row = ItemRepo::by_id(&w.repos, item).unwrap().unwrap();
    FileRepo::set_probe(
        &w.repos,
        row.files[0].id,
        Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(1000),
            bitrate: Some(128_000),
            streams: vec![StreamRow {
                idx: 0,
                kind: Some(StreamKind::Audio),
                codec: Some("mp3".into()),
                ..StreamRow::default()
            }],
            tags: Some(MusicTags {
                artist: Some(artist.into()),
                ..MusicTags::default()
            }),
        },
    )
    .unwrap();
}

/// "A feat. B" is two people; a guest who is also an album artist is that album artist (one page,
/// no second entry); guests are listed once however they are spelled (the smallest spelling shows); paging and
/// `TotalRecordCount` cover real and guest artists together.
#[tokio::test]
async fn feat_names_split_guests_merge_with_real_artists_and_paging_is_exact() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    // A second album artist, "Zed", with one track.
    let dir = DirRef {
        library: m.lib,
        abs_path: w.root.join("music").join("Zed"),
    };
    std::fs::create_dir_all(&dir.abs_path).unwrap();
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let zed = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            container(m.lib, ItemKind::Artist, "Zed", None),
            container(
                m.lib,
                ItemKind::Album,
                "Zed Album",
                Some(ParentRef::InBatch(0)),
            ),
            track(m.lib, &dir, 1, "Zed Song", 1, "z.mp3", "mp3", "mp3", 10),
        ],
    )
    .unwrap();
    set_artist_tag(&w, m.t_flac, "Band feat. Guest One");
    set_artist_tag(&w, m.t_mp3, "guest two; ZED");
    set_artist_tag(&w, m.t_m4a, "Guest Two");
    let names = |v: &Value| -> Vec<String> {
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Name"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = ok(&w, &t, "/Artists").await;
    assert_eq!(names(&all), ["Band", "Guest One", "Guest Two", "Zed"]);
    assert_eq!(all["TotalRecordCount"], 4);
    let page = ok(&w, &t, "/Artists?StartIndex=1&Limit=2").await;
    assert_eq!(names(&page), ["Guest One", "Guest Two"]);
    assert_eq!(page["TotalRecordCount"], 4);
    assert_eq!(page["StartIndex"], 1);
    let last = ok(&w, &t, "/Artists?StartIndex=3&Limit=5").await;
    assert_eq!(names(&last), ["Zed"]);
    assert_eq!(last["TotalRecordCount"], 4);
    let desc = ok(&w, &t, "/Artists?SortOrder=Descending&Limit=1").await;
    assert_eq!(names(&desc), ["Zed"]);
    assert_eq!(desc["TotalRecordCount"], 4);
    let beyond = ok(&w, &t, "/Artists?StartIndex=9").await;
    assert!(names(&beyond).is_empty());
    assert_eq!(beyond["TotalRecordCount"], 4);
    let found = ok(&w, &t, "/Artists?SearchTerm=guest").await;
    assert_eq!(names(&found), ["Guest One", "Guest Two"]);
    assert_eq!(found["TotalRecordCount"], 2);
    // The track: two people, the album artist keeps the real id.
    let one = ok(&w, &t, &format!("/Items/{}", m.t_flac)).await;
    assert_eq!(one["Artists"], json!(["Band", "Guest One"]));
    assert_eq!(one["ArtistItems"][0]["Id"], m.artist.to_string());
    assert_eq!(one["ArtistItems"][1]["Name"], "Guest One");
    let guest_id = one["ArtistItems"][1]["Id"].as_str().unwrap().to_owned();
    assert_eq!(
        ok(&w, &t, &format!("/Artists/{guest_id}")).await["Name"],
        "Guest One"
    );
    // The guest who is an album artist elsewhere: their page is the real one.
    let two = ok(&w, &t, &format!("/Items/{}", m.t_mp3)).await;
    assert_eq!(two["Artists"], json!(["guest two", "ZED"]));
    let zed_guest = two["ArtistItems"][1]["Id"].as_str().unwrap().to_owned();
    let page = ok(&w, &t, &format!("/Artists/{zed_guest}")).await;
    assert_eq!(page["Id"], zed[0].to_string());
    assert_eq!(page["Name"], "Zed");
    let page = ok(&w, &t, &format!("/Items/{zed_guest}")).await;
    assert_eq!(page["Id"], zed[0].to_string());
    // Its mix holds Zed's own track and the track naming them as a guest.
    let mix = ok(&w, &t, &format!("/Items/{zed_guest}/InstantMix")).await;
    let got = names(&mix);
    assert!(got.contains(&"Song Two".to_owned()) && got.contains(&"Zed Song".to_owned()));
}

/// Names the genre of the items put into `genres` (the fake item repo gives lists none).
#[derive(Default)]
struct GenreMeta {
    genres: std::sync::Mutex<std::collections::HashMap<Id, String>>,
}

impl MetaRepo for GenreMeta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, item: Id, kind: &str) -> Result<Vec<String>> {
        let g = self.genres.lock().unwrap().get(&item).cloned();
        Ok(g.filter(|_| kind == "genre").into_iter().collect())
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
}

/// Artists A and B play Jazz, C plays Metal; four tracks each. Returns (a1, a-ids, b-ids, c-ids).
fn mix_library(w: &World, meta: &GenreMeta) -> (Id, Vec<Id>, Vec<Id>, Vec<Id>) {
    let root = w.root.join("mixmusic");
    std::fs::create_dir_all(&root).unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Mix".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let d = DirRef {
        library: lib.id,
        abs_path: root,
    };
    DirRepo::upsert(&w.repos, &d, None, 0, 0, 0, 1).unwrap();
    let mut batch = Vec::new();
    for (i, name) in ["Aaa", "Bbb", "Ccc"].iter().enumerate() {
        let at = batch.len();
        batch.push(container(lib.id, ItemKind::Artist, name, None));
        batch.push(container(
            lib.id,
            ItemKind::Album,
            &format!("{name} Album"),
            Some(ParentRef::InBatch(at)),
        ));
        for n in 1..=4u32 {
            batch.push(track(
                lib.id,
                &d,
                at + 1,
                &format!("{name} {n}"),
                n,
                &format!("{i}{n}.flac"),
                "flac",
                "flac",
                100,
            ));
        }
    }
    let ids = ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let group = |g: usize| ids[g * 6 + 2..g * 6 + 6].to_vec();
    let (a, b, c) = (group(0), group(1), group(2));
    for id in a.iter().chain(&b) {
        w.repos.set_genres(*id, &["Jazz"]);
        meta.genres.lock().unwrap().insert(*id, "Jazz".into());
    }
    for id in &c {
        w.repos.set_genres(*id, &["Metal"]);
        meta.genres.lock().unwrap().insert(*id, "Metal".into());
    }
    (a[0], a, b, c)
}

fn mix_names(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

fn mix_ids(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn instant_mix_is_ranked_same_genre_first_and_honours_the_extension_keys() {
    let meta = std::sync::Arc::new(GenreMeta::default());
    let w = world_with({
        let m = std::sync::Arc::clone(&meta);
        move |c| c.with_meta(m)
    });
    let (a1, a, b, c) = mix_library(&w, &meta);
    let t = w.login("alice").await;
    let metal: Vec<String> = c.iter().map(Id::to_string).collect();

    let r = ok(&w, &t, &format!("/Items/{a1}/InstantMix?Limit=6")).await;
    let ids = mix_ids(&r);
    assert_eq!(ids.len(), 6);
    assert_eq!(
        ids[0],
        a1.to_string(),
        "a song seed leads: {:?}",
        mix_names(&r)
    );
    assert!(
        ids.iter().all(|i| !metal.contains(i)),
        "Jazz before Metal: {:?}",
        mix_names(&r)
    );
    assert_eq!(r["TotalRecordCount"], 6);

    // Same call, same seed, same moment: a different order is allowed, but never a repeat.
    let uniq: std::collections::HashSet<&String> = ids.iter().collect();
    assert_eq!(uniq.len(), ids.len());

    // ExcludeItemIds: none of the named tracks come back.
    let skip: Vec<String> = b.iter().chain(&a[1..2]).map(Id::to_string).collect();
    let r = ok(
        &w,
        &t,
        &format!(
            "/Songs/{a1}/InstantMix?Limit=50&ExcludeItemIds={}",
            skip.join(",")
        ),
    )
    .await;
    let ids = mix_ids(&r);
    assert!(
        !ids.is_empty() && ids.iter().all(|i| !skip.contains(i)),
        "{ids:?}"
    );

    // Offset is accepted and keeps the answer valid.
    let r = ok(
        &w,
        &t,
        &format!("/Albums/{}/InstantMix?Limit=5&Offset=40", a1),
    )
    .await;
    assert!(r["Items"].as_array().unwrap().len() <= 5);

    // A genre id seeds the mix: Jazz tracks first.
    let genres = ok(&w, &t, "/MusicGenres").await;
    let jazz = genres["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["Name"] == "Jazz")
        .unwrap()["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = ok(&w, &t, &format!("/MusicGenres/{jazz}/InstantMix?Limit=6")).await;
    let ids = mix_ids(&r);
    assert_eq!(ids.len(), 6);
    assert!(ids.iter().all(|i| !metal.contains(i)), "{ids:?}");

    // Limit up to 500 is accepted.
    let r = ok(&w, &t, &format!("/Items/{a1}/InstantMix?Limit=500")).await;
    assert_eq!(r["Items"].as_array().unwrap().len(), 12);
}

#[tokio::test]
async fn instant_mix_errors_and_empty_answers() {
    let w = world();
    let (a1, _, _, _) = mix_library(&w, &GenreMeta::default());
    let m = seed(&w);
    ItemRepo::set_tree_playlists(
        &w.repos,
        m.lib,
        vec![
            TreePlaylist {
                rel_path: "Lists/Empty.m3u".into(),
                name: "Empty".into(),
                tracks: vec![],
                missing: 0,
            },
            TreePlaylist {
                rel_path: "Lists/Road.m3u".into(),
                name: "Road".into(),
                tracks: vec![m.t_mp3],
                missing: 0,
            },
        ],
        false,
        1,
    )
    .unwrap();
    let t = w.login("alice").await;
    let status = |uri: String| {
        let (w, t) = (&w, &t);
        async move { w.send(get(&uri).token(t)).await.status }
    };
    let nowhere = Id::from_bytes([9; 16]);
    assert_eq!(
        status(format!("/Items/{nowhere}/InstantMix")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status("/Items/not-an-id/InstantMix".into()).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(format!("/Items/{a1}/InstantMix?Limit=abc")).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(format!("/Items/{a1}/InstantMix?ExcludeItemIds=zzz")).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(format!("/Playlists/{nowhere}/InstantMix")).await,
        StatusCode::NOT_FOUND
    );

    // Playlists: the empty one answers 200 with no items, the other mixes around its track.
    let list = ok(&w, &t, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    let pid = |name: &str| {
        list["Items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["Name"] == name)
            .unwrap()["Id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let r = ok(&w, &t, &format!("/Playlists/{}/InstantMix", pid("Empty"))).await;
    assert_eq!(r["Items"], json!([]));
    assert_eq!(r["TotalRecordCount"], 0);
    let r = ok(
        &w,
        &t,
        &format!("/Playlists/{}/InstantMix?Limit=20", pid("Road")),
    )
    .await;
    assert!(!mix_ids(&r).is_empty());

    // No playback right: 403.
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.enable_media_playback = false;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let bt = w.login("alice").await;
    let r = w
        .send(get(&format!("/Items/{a1}/InstantMix")).token(&bt))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json());
}
