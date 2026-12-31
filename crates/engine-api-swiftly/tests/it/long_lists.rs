//! Lists longer than one page and than one id filter (500 values): 1,100 titles behind one collection, person, playlist,
//! watchlist, artist, series. Each page is opened as an app does, over both interfaces, and names every title once.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_api_swiftly::{HealthBoard, NoScan, ServerInfo, V1State};
use engine_auth::hash_password;
use engine_core::{Core, CoreConfig, Repos, Session};
use engine_db::Store;
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const N: usize = 1_100;
/// How many of the films stand in the library bob sees.
const OPEN: usize = 700;

struct Big {
    store: Store,
    core: Core,
    v1: Router,
    jf: Router,
    films: [Id; 2],
    alice: Id,
    alice_token: String,
    bob_token: String,
}

fn row(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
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
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

async fn send(app: &Router, method: Method, uri: &str, token: &str, body: Value) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("x-emby-token", token)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::OK, "{uri}: {v}");
    v
}

fn library(store: &Store, name: &str, kind: LibraryKind) -> Id {
    LibraryRepo::create(
        store,
        NewLibrary {
            name: name.into(),
            kind,
            roots: vec![format!("/{name}").into()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id
}

async fn big() -> Big {
    let store = Store::new();
    let films = ["Open", "Private"].map(|n| library(&store, n, LibraryKind::Movies));
    let pw = hash_password("secret-pass").unwrap();
    let user = |name: &str, policy: Policy| {
        UserRepo::create(
            &store,
            NewUser {
                name: name.into(),
                password_hash: Some(pw.clone()),
                policy,
                now: 1,
            },
        )
        .unwrap()
        .id
    };
    let alice = user("alice", Policy::default());
    user(
        "bob",
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![films[0]],
            ..Policy::default()
        },
    );
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([0xab; 16]),
            server_name: "Test Engine".into(),
            quick_connect_enabled: false,
        },
    )
    .with_playlists(Arc::new(store.clone()))
    .with_meta(Arc::new(store.clone()));
    let v1 = engine_api_swiftly::router(V1State {
        core: core.clone(),
        health: HealthBoard::default(),
        scan: Arc::new(NoScan),
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    });
    let jf = engine_api_jellyfin::router(core.clone());
    let mut tokens = Vec::new();
    for name in ["alice", "bob"] {
        let body = json!({"username": name, "password": "secret-pass", "deviceId": name});
        let v = send(&v1, Method::POST, "/auth/login", "", body).await;
        tokens.push(v["token"].as_str().unwrap().to_owned());
    }
    let bob_token = tokens.pop().unwrap();
    Big {
        store,
        core,
        v1,
        jf,
        films,
        alice,
        alice_token: tokens.pop().unwrap(),
        bob_token,
    }
}

fn set(ids: &[Id]) -> BTreeSet<String> {
    ids.iter().map(|i| i.to_string()).collect()
}

/// Every id exactly once.
#[track_caller]
fn whole(what: &str, got: &[String], want: &[Id]) {
    let once: BTreeSet<String> = got.iter().cloned().collect();
    assert_eq!(got.len(), once.len(), "{what}: a title came twice");
    assert_eq!(once.len(), want.len(), "{what}: number of titles");
    assert!(once == set(want), "{what}: other titles");
}

fn field(rows: &Value, at: &str) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|r| r.pointer(at).unwrap().as_str().unwrap().replace('-', ""))
        .collect()
}

impl Big {
    fn session(&self) -> Session {
        self.core.authenticate(&self.alice_token, None).unwrap()
    }

    /// `N` films, `OPEN` of them where bob sees them.
    fn add_films(&self) -> Vec<Id> {
        let rows = (0..N)
            .map(|n| {
                let lib = self.films[usize::from(n >= OPEN)];
                let mut r = row(lib, ItemKind::Movie, &format!("Film {n:04}"), None);
                r.premiere_at = Some(n as i64);
                r
            })
            .collect();
        ItemRepo::upsert_batch(&self.store, rows).unwrap()
    }

    async fn v1(&self, token: &str, uri: &str) -> Value {
        send(&self.v1, Method::GET, uri, token, Value::Null).await
    }

    /// A list of our own interface, page after page; `at` is where a row keeps its id.
    async fn v1_pages(&self, token: &str, uri: &str, at: &str) -> (Vec<String>, u64) {
        let (mut out, mut cursor, mut total) = (Vec::new(), String::new(), 0);
        loop {
            let sep = if uri.contains('?') { '&' } else { '?' };
            let page = self.v1(token, &format!("{uri}{sep}limit=90{cursor}")).await;
            let got = field(&page["items"], at);
            assert!(got.len() <= 90);
            out.extend(got);
            total = page["total"].as_u64().unwrap_or(total);
            match page["nextCursor"].as_str() {
                Some(c) => cursor = format!("&cursor={c}"),
                None => return (out, total),
            }
        }
    }

    async fn jf(&self, token: &str, uri: &str) -> (Vec<String>, u64) {
        let v = send(&self.jf, Method::GET, uri, token, Value::Null).await;
        (
            field(&v["Items"], "/Id"),
            v["TotalRecordCount"].as_u64().unwrap(),
        )
    }

    /// The same list of the Jellyfin interface in one piece and in pages: every title once, the total right.
    async fn jf_whole(&self, token: &str, uri: &str, want: &[Id]) {
        let (all, total) = self.jf(token, uri).await;
        whole(uri, &all, want);
        assert_eq!(total, want.len() as u64, "{uri}");
        let mut paged = Vec::new();
        for start in (0..want.len() + 300).step_by(300) {
            let (page, total) = self
                .jf(token, &format!("{uri}&StartIndex={start}&Limit=300"))
                .await;
            assert_eq!(total, want.len() as u64, "{uri} from {start}");
            paged.extend(page);
        }
        assert_eq!(paged, all, "{uri}: the pages are the list");
    }
}

#[tokio::test]
async fn a_collection_of_1100_films_opens_and_nobody_sees_more_than_theirs() {
    let w = big().await;
    let films = w.add_films();
    let set = MetaRepo::create_collection(&w.store, w.films[0], "All", None, 1).unwrap();
    let empty = MetaRepo::create_collection(&w.store, w.films[0], "Empty", None, 1).unwrap();
    MetaRepo::add_collection_items(&w.store, set, &films, 1).unwrap();
    for (token, want) in [(&w.alice_token, &films[..]), (&w.bob_token, &films[..OPEN])] {
        let uri = format!("/items?collection={set}");
        let (got, total) = w.v1_pages(token, &uri, "/id").await;
        whole(&uri, &got, want);
        assert_eq!(total, want.len() as u64);
        w.jf_whole(token, &format!("/Items?ParentId={set}"), want)
            .await;
        // With more filters the collection stays the limit.
        let more = format!("/Items?ParentId={set}&Recursive=true&IncludeItemTypes=Movie");
        w.jf_whole(token, &format!("{more}&SearchTerm=film"), want)
            .await;
        let (none, _) = w.jf(token, &format!("{more}&IsFavorite=true")).await;
        assert!(none.is_empty());
        let (series, _) = w
            .jf(
                token,
                &format!("/Items?ParentId={set}&IncludeItemTypes=Series"),
            )
            .await;
        assert!(series.is_empty());
        // `Ids` picks among the members.
        let two = format!("/Items?ParentId={set}&Ids={},{set}", want[want.len() - 1]);
        let (got, total) = w.jf(token, &two).await;
        whole(&two, &got, &want[want.len() - 1..]);
        assert_eq!(total, 1);
        // An empty collection is empty, not everything.
        let (got, total) = w.jf(token, &format!("/Items?ParentId={empty}")).await;
        assert_eq!((got.len(), total), (0, 0));
        let v = w.v1(token, &format!("/items?collection={empty}")).await;
        assert_eq!(
            (v["items"].as_array().unwrap().len(), &v["total"]),
            (0, &json!(0))
        );
    }
    // More ids than the filter takes from outside: the members among them, as before.
    let many: Vec<String> = films[OPEN - 501..OPEN].iter().map(Id::to_string).collect();
    let uri = format!("/Items?ParentId={set}&Ids={}", many.join(","));
    let (got, total) = w.jf(&w.bob_token, &uri).await;
    whole("501 ids", &got, &films[OPEN - 501..OPEN]);
    assert_eq!(total, 501);
    let uri = format!("/Items?ParentId={empty}&Ids={}", many.join(","));
    assert_eq!(w.jf(&w.bob_token, &uri).await, (vec![], 0));
    // A film bob may not see does not come by its id either.
    let hidden = format!("/Items?ParentId={set}&Ids={}", films[N - 1]);
    assert_eq!(w.jf(&w.bob_token, &hidden).await.0.len(), 0);
}

#[tokio::test]
async fn a_person_in_1100_films_opens_with_all_of_them() {
    let w = big().await;
    let films = w.add_films();
    for f in &films {
        let patch = MetaPatch {
            people: Some(vec![PersonCredit {
                name: "Mika Rosen".into(),
                kind: "actor".into(),
                role: None,
                tmdb_id: Some(7),
                profile: None,
            }]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&w.store, *f, patch, 1).unwrap();
    }
    let person = MetaRepo::people(&w.store, films[0]).unwrap()[0].person_id;
    for (token, want) in [(&w.alice_token, &films[..]), (&w.bob_token, &films[..OPEN])] {
        let uri = format!("/persons/{person}");
        let v = w.v1(token, &uri).await;
        whole(&uri, &field(&v["credits"], "/id"), want);
        w.jf_whole(
            token,
            &format!("/Items?PersonIds={person}&Recursive=true"),
            want,
        )
        .await;
        let (people, _) = w.jf(token, "/Persons?Limit=10").await;
        assert_eq!(people.len(), 1);
        let one = send(
            &w.jf,
            Method::GET,
            "/Persons/Mika%20Rosen",
            token,
            Value::Null,
        )
        .await;
        assert_eq!(one["Name"], "Mika Rosen");
    }
}

#[tokio::test]
async fn a_playlist_and_a_watchlist_of_1100_films_open_whole() {
    let w = big().await;
    let films = w.add_films();
    let set = MetaRepo::create_collection(&w.store, w.films[0], "All", None, 1).unwrap();
    MetaRepo::add_collection_items(&w.store, set, &films, 1).unwrap();
    let s = w.session();
    for from in [&films[..], &[set]] {
        let list = w
            .core
            .create_playlist(&s, "Long", Some(PlaylistMedia::Video), from)
            .unwrap()
            .id;
        let uri = format!("/playlists/{list}");
        let (got, total) = w.v1_pages(&w.alice_token, &uri, "/item/id").await;
        whole(&uri, &got, &films);
        assert_eq!(total, N as u64);
        for uri in [
            format!("/Playlists/{list}/Items?Fields=Path"),
            format!("/Items?ParentId={list}"),
        ] {
            w.jf_whole(&w.alice_token, &uri, &films).await;
        }
    }

    let marks = films
        .iter()
        .map(|f| {
            let key = ItemRepo::by_id(&w.store, *f).unwrap().unwrap().content_key;
            let mut d = UserItemData::new(w.alice, key, 1);
            d.is_favorite = true;
            d.favorited_at = Some(1);
            d
        })
        .collect();
    UserItemDataRepo::set_many(&w.store, marks).unwrap();
    let uri = "/items?favorite=true&recursive=true&kind=movie,series";
    let (got, total) = w.v1_pages(&w.alice_token, uri, "/id").await;
    whole(uri, &got, &films);
    assert_eq!(total, N as u64);
    w.jf_whole(
        &w.alice_token,
        "/Items?IsFavorite=true&Recursive=true&IncludeItemTypes=Movie",
        &films,
    )
    .await;
}

#[tokio::test]
async fn a_series_of_1100_episodes_opens_whole_and_is_marked_whole() {
    let w = big().await;
    let lib = library(&w.store, "Shows", LibraryKind::Shows);
    let series = row(lib, ItemKind::Series, "Daily", None);
    let mut season = row(
        lib,
        ItemKind::Season,
        "Season 1",
        Some(ParentRef::InBatch(0)),
    );
    season.numbers = Some(Numbers {
        season: Some(1),
        ..Numbers::default()
    });
    let mut rows = vec![series, season];
    rows.extend((1..=N).map(|n| {
        let title = format!("Episode {n:04}");
        let mut e = row(lib, ItemKind::Episode, &title, Some(ParentRef::InBatch(1)));
        e.numbers = Some(Numbers {
            season: Some(1),
            episode: Some(n as u32),
            ..Numbers::default()
        });
        e
    }));
    let ids = ItemRepo::upsert_batch(&w.store, rows).unwrap();
    let (series, season, episodes) = (ids[0], ids[1], &ids[2..]);
    let t = &w.alice_token;
    let uri = format!("/items?parentId={season}");
    whole(&uri, &w.v1_pages(t, &uri, "/id").await.0, episodes);
    for uri in [
        format!("/Shows/{series}/Episodes?Fields=Path"),
        format!("/Shows/{series}/Episodes?SeasonId={season}"),
        format!("/Items?ParentId={season}"),
        format!("/Items?ParentId={series}&Recursive=true&IncludeItemTypes=Episode"),
    ] {
        w.jf_whole(t, &uri, episodes).await;
    }
    w.core.set_played(&w.session(), series, true, None).unwrap();
    let seen =
        format!("/Items?ParentId={series}&Recursive=true&IsPlayed=true&IncludeItemTypes=Episode");
    w.jf_whole(t, &seen, episodes).await;
    let list = w
        .core
        .create_playlist(&w.session(), "Days", Some(PlaylistMedia::Video), &[series])
        .unwrap();
    assert_eq!(list.entry_count, N as u32);
}

/// `N` artists; each has one album with one song, and "Mira Vale" is named on every song. One more artist has `N`
/// songs on one album.
struct Music {
    artists: Vec<Id>,
    albums: Vec<Id>,
    songs: Vec<Id>,
    busy: Id,
    busy_songs: Vec<Id>,
}

fn add_music(w: &Big) -> Music {
    let lib = library(&w.store, "Music", LibraryKind::Music);
    let dir = DirRef {
        library: lib,
        abs_path: "/Music/all".into(),
    };
    DirRepo::upsert(&w.store, &dir, None, 0, 0, 0, 1).unwrap();
    let song = |title: String, parent: usize, singer: &str| {
        let mut t = row(
            lib,
            ItemKind::Track,
            &title,
            Some(ParentRef::InBatch(parent)),
        );
        t.files = vec![FileUpsert {
            dir: dir.clone(),
            name: format!("{title}.flac"),
            size: 5,
            mtime_ns: 5,
            created_ms: None,
            inode: None,
            kind: FileKind::Audio,
            part_no: None,
            version_label: None,
            probe_tier: 1,
            media: Some(Tier1Info {
                container: "flac".into(),
                duration_ms: Some(200_000),
                bitrate: Some(900_000),
                streams: vec![],
                tags: Some(MusicTags {
                    artist: Some(singer.into()),
                    ..MusicTags::default()
                }),
            }),
            existing_file: None,
        }];
        t
    };
    let mut rows = Vec::new();
    for n in 0..N {
        let name = format!("Band {n:04}");
        rows.push(row(lib, ItemKind::Artist, &name, None));
        let album = format!("Album {n:04}");
        rows.push(row(
            lib,
            ItemKind::Album,
            &album,
            Some(ParentRef::InBatch(3 * n)),
        ));
        rows.push(song(
            format!("Song {n:04}"),
            3 * n + 1,
            &format!("{name} feat. Mira Vale"),
        ));
    }
    let at = rows.len();
    rows.push(row(lib, ItemKind::Artist, "Busy", None));
    rows.push(row(
        lib,
        ItemKind::Album,
        "Works",
        Some(ParentRef::InBatch(at)),
    ));
    rows.extend((0..N).map(|n| song(format!("Work {n:04}"), at + 1, "Busy")));
    let ids = ItemRepo::upsert_batch(&w.store, rows).unwrap();
    let every = |k: usize| ids[..at].iter().copied().skip(k).step_by(3).collect();
    Music {
        artists: every(0),
        albums: every(1),
        songs: every(2),
        busy: ids[at],
        busy_songs: ids[at + 2..].to_vec(),
    }
}

#[tokio::test]
async fn an_artist_with_1100_songs_opens_whole_and_goes_into_a_playlist_whole() {
    let w = big().await;
    let m = add_music(&w);
    let t = &w.alice_token;
    let uri = format!("/music/tracks?artistId={}", m.busy);
    whole(&uri, &w.v1_pages(t, &uri, "/id").await.0, &m.busy_songs);
    let v = w.v1(t, &format!("/music/artists/{}", m.busy)).await;
    assert_eq!(v["trackCount"], N);
    for by in ["ArtistIds", "AlbumArtistIds", "ParentId"] {
        let uri = format!(
            "/Items?{by}={}&Recursive=true&IncludeItemTypes=Audio",
            m.busy
        );
        w.jf_whole(t, &uri, &m.busy_songs).await;
    }
    // By the id apps get for the name in the tags.
    let named = engine_api_jellyfin::performing_artist_id("Busy");
    let songs = engine_api_jellyfin::performing_tracks(&w.core, &w.session(), named).unwrap();
    let songs: Vec<String> = songs.iter().map(|v| v.row.id.to_string()).collect();
    whole("songs by the name", &songs, &m.busy_songs);

    let list = w
        .core
        .create_playlist(&w.session(), "Busy", None, &[m.busy])
        .unwrap()
        .id;
    let v = w.v1(t, &format!("/music/playlists/{list}")).await;
    whole("music playlist", &field(&v["tracks"], "/id"), &m.busy_songs);
    w.jf_whole(
        t,
        &format!("/Playlists/{list}/Items?Fields=Path"),
        &m.busy_songs,
    )
    .await;
}

#[tokio::test]
async fn somebody_named_on_1100_songs_has_all_songs_and_albums() {
    let w = big().await;
    let m = add_music(&w);
    let t = &w.alice_token;
    let guest = engine_api_jellyfin::performing_artist_id("Mira Vale");
    let v = w.v1(t, &format!("/music/artists/{guest}")).await;
    assert_eq!(v["trackCount"], N);
    whole(
        "albums of the guest",
        &field(&v["albums"], "/id"),
        &m.albums,
    );
    for (what, kind, want) in [
        ("tracks", "Audio", &m.songs),
        ("albums", "MusicAlbum", &m.albums),
    ] {
        let uri = format!("/music/{what}?artistId={guest}");
        let (got, total) = w.v1_pages(t, &uri, "/id").await;
        whole(&uri, &got, want);
        assert_eq!(total, N as u64);
        let uri = format!("/Items?ArtistIds={guest}&Recursive=true&IncludeItemTypes={kind}");
        w.jf_whole(t, &uri, want).await;
    }
    // The albums heard last, of this artist only.
    let s = w.session();
    for song in [m.busy_songs[0], m.songs[7]] {
        w.core.set_played(&s, song, true, None).unwrap();
    }
    let uri = format!("/music/albums?artistId={guest}&sort=recent");
    whole(&uri, &w.v1_pages(t, &uri, "/id").await.0, &m.albums[7..8]);
}

#[tokio::test]
async fn a_library_of_1100_artists_is_listed_whole() {
    let w = big().await;
    let m = add_music(&w);
    let t = &w.alice_token;
    let mut real = m.artists.clone();
    real.push(m.busy);
    let (got, _) = w.v1_pages(t, "/music/artists?sort=alpha", "/id").await;
    whole("/music/artists", &got, &real);
    w.jf_whole(t, "/Artists/AlbumArtists?Fields=Path", &real)
        .await;
    // `/Artists` names the guest too.
    real.push(engine_api_jellyfin::performing_artist_id("Mira Vale"));
    w.jf_whole(t, "/Artists?Fields=Path", &real).await;
}
