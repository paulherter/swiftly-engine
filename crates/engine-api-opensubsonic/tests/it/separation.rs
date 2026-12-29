//! Music apart from films: a library of movies and shows is never an artist, album or song for a
//! Subsonic app, in no list, search, genre, favourite or folder answer.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::*;

use crate::common::*;

fn video(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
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

#[tokio::test]
async fn subsonic_apps_never_get_movies_shows_or_episodes() {
    let w = world();
    let films = LibraryRepo::create(
        &w.store,
        NewLibrary {
            name: "Films".into(),
            kind: LibraryKind::Movies,
            roots: vec![w.root.join("films")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &w.store,
        vec![
            video(films.id, ItemKind::Movie, "Film Song", None),
            video(films.id, ItemKind::Series, "Show Song", None),
            video(
                films.id,
                ItemKind::Season,
                "Season Song",
                Some(ParentRef::InBatch(1)),
            ),
            video(
                films.id,
                ItemKind::Episode,
                "Episode Song",
                Some(ParentRef::InBatch(2)),
            ),
        ],
    )
    .unwrap();
    // Same genre as the songs, and every one of them favourite and played: the worst case.
    for id in &ids {
        MetaRepo::apply_meta(
            &w.store,
            *id,
            MetaPatch {
                genres: Some(vec!["Rock".into()]),
                ..MetaPatch::default()
            },
            1,
        )
        .unwrap();
    }
    for key in [
        "Movie:Film Song",
        "Series:Show Song",
        "Episode:Episode Song",
    ] {
        let mut d = UserItemData::new(w.alice, key, 5);
        d.is_favorite = true;
        d.favorited_at = Some(5);
        d.played = true;
        d.play_count = 3;
        d.last_played_at = Some(5);
        UserItemDataRepo::set(&w.store, d).unwrap();
    }

    let calls = [
        "getMusicFolders",
        "getIndexes",
        "getArtists",
        "getGenres",
        "getAlbumList2?type=newest&size=50",
        "getAlbumList2?type=random&size=50",
        "getAlbumList2?type=alphabeticalByName&size=50",
        "getAlbumList2?type=frequent&size=50",
        "getAlbumList2?type=recent&size=50",
        "getAlbumList2?type=starred&size=50",
        "getAlbumList2?type=byYear&fromYear=1900&toYear=2100&size=50",
        "getAlbumList2?type=byGenre&genre=Rock&size=50",
        "getAlbumList?type=newest&size=50",
        "getRandomSongs?size=50",
        "getRandomSongs?size=50&genre=Rock",
        "getSongsByGenre?genre=Rock&count=50",
        "getStarred",
        "getStarred2",
        "search3?query=Song&songCount=50&albumCount=50&artistCount=50",
        "search3?query=&songCount=50&albumCount=50&artistCount=50",
        "search3?query=Film&songCount=50&albumCount=50&artistCount=50",
    ];
    let mut songs_seen = 0;
    for call in calls {
        let text = w.call("alice", call).await.to_string();
        for video_title in ["Film Song", "Show Song", "Season Song", "Episode Song"] {
            assert!(
                !text.contains(video_title),
                "{call} leaked {video_title}: {text}"
            );
        }
        songs_seen += text.matches("Song One").count();
    }
    // The music itself still comes through, so the check above is not a check of empty answers.
    assert!(songs_seen > 0);
    // By id, a video is no directory, album, artist or song either.
    for (call, id) in [
        ("getMusicDirectory", ids[0]),
        ("getAlbum", ids[0]),
        ("getArtist", ids[1]),
        ("getSong", ids[0]),
        ("getSong", ids[3]),
    ] {
        let j = w.call("alice", &format!("{call}?id={id}")).await;
        assert_eq!(j["status"], "failed", "{call} {id}: {j}");
    }
}
