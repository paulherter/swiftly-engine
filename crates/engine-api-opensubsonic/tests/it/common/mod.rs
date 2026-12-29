//! A real database (the in-memory test store), a music library with files on disk, three people
//! and the router.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use engine_api_opensubsonic::{AppPasswords, TestPeer};
use engine_auth::hash_password;
use engine_core::{Core, CoreConfig, Repos};
use engine_db::Store;
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub const PASSWORD: &str = "secret-pass";

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct World {
    pub app: Router,
    pub store: Store,
    pub core: Core,
    pub apps: AppPasswords,
    pub root: PathBuf,
    pub alice: Id,
    pub bob: Id,
    pub carl: Id,
    pub lib: Id,
    pub artist: Id,
    pub safe: Id,
    pub hidden: Id,
    pub song1: Id,
    pub song2: Id,
    pub secret_song: Id,
    pub flac: Vec<u8>,
}

pub fn bytes_of(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

pub fn container(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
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

pub fn track(
    lib: Id,
    dir: &DirRef,
    parent: usize,
    title: &str,
    n: u32,
    fname: &str,
    size: u64,
) -> ItemUpsert {
    let mut t = container(
        lib,
        ItemKind::Track,
        title,
        Some(ParentRef::InBatch(parent)),
    );
    t.year = None;
    t.numbers = Some(Numbers {
        season: Some(1),
        episode: Some(n),
        ..Numbers::default()
    });
    t.files = vec![FileUpsert {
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
            container: "flac".into(),
            duration_ms: Some(200_000),
            bitrate: Some(900_000),
            streams: vec![StreamRow {
                idx: 0,
                kind: Some(StreamKind::Audio),
                codec: Some("flac".into()),
                channels: Some(2),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                is_default: true,
                ..StreamRow::default()
            }],
            tags: None,
        }),
        existing_file: None,
    }];
    t
}

pub fn world() -> World {
    build(true, |c| c)
}

/// The same world with a changed core (a transcoder, for example).
pub fn world_with(f: impl FnOnce(Core) -> Core) -> World {
    build(true, f)
}

/// A server whose music library is not switched on.
pub fn world_music_off() -> World {
    build(false, |c| c)
}

fn build(music_on: bool, tweak: impl FnOnce(Core) -> Core) -> World {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("engine-osub-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (d1, d2) = (root.join("Band/Safe Album"), root.join("Band/Hidden Album"));
    std::fs::create_dir_all(&d1).unwrap();
    std::fs::create_dir_all(&d2).unwrap();
    let flac = bytes_of(4000);
    std::fs::write(d1.join("01 Song One.flac"), &flac).unwrap();
    std::fs::write(d1.join("02 Song Two.flac"), bytes_of(3000)).unwrap();
    std::fs::write(d2.join("01 Secret Song.flac"), bytes_of(2000)).unwrap();
    std::fs::write(
        d1.join("01 Song One.lrc"),
        "[ar:Band]\n[00:01.50]Hello\n[00:00.50]World\n",
    )
    .unwrap();
    std::fs::write(d1.join("cover.jpg"), [0xff, 0xd8, 0xff, 0xd9]).unwrap();

    let store = Store::new();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: music_on,
            now: 1,
        },
    )
    .unwrap();
    let dir = |p: &std::path::Path| {
        let r = DirRef {
            library: lib.id,
            abs_path: p.to_path_buf(),
        };
        DirRepo::upsert(&store, &r, None, 0, 0, 0, 1).unwrap();
        r
    };
    let (r1, r2) = (dir(&d1), dir(&d2));
    let ids = ItemRepo::upsert_batch(
        &store,
        vec![
            container(lib.id, ItemKind::Artist, "Band", None),
            container(
                lib.id,
                ItemKind::Album,
                "Safe Album",
                Some(ParentRef::InBatch(0)),
            ),
            container(
                lib.id,
                ItemKind::Album,
                "Hidden Album",
                Some(ParentRef::InBatch(0)),
            ),
            track(lib.id, &r1, 1, "Song One", 1, "01 Song One.flac", 4000),
            track(lib.id, &r1, 1, "Song Two", 2, "02 Song Two.flac", 3000),
            track(
                lib.id,
                &r2,
                2,
                "Secret Song",
                1,
                "01 Secret Song.flac",
                2000,
            ),
        ],
    )
    .unwrap();
    store.set_official_rating(ids[0], Some("PG")).unwrap();
    store.set_official_rating(ids[1], Some("PG")).unwrap();
    store.set_official_rating(ids[2], Some("R")).unwrap();
    ImageRepo::set(
        &store,
        ImageRow {
            id: Id::from_bytes([9; 16]),
            owner: ImageOwner::Item,
            owner_id: ids[1],
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: d1.join("cover.jpg").to_string_lossy().into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "tag123".into(),
            fetched_at: 1,
        },
    )
    .unwrap();

    for (item, genres) in [
        (ids[1], vec!["Rock"]),
        (ids[2], vec!["Metal"]),
        (ids[3], vec!["Rock"]),
        (ids[4], vec!["Rock", "Jazz"]),
        (ids[5], vec!["Metal"]),
    ] {
        let patch = MetaPatch {
            genres: Some(genres.into_iter().map(str::to_owned).collect()),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&store, item, patch, 1).unwrap();
    }

    let pw = hash_password(PASSWORD).unwrap();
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
    let bob = user(
        "bob",
        Policy {
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
    );
    let carl = user(
        "carl",
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![],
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
    let core = tweak(core);
    let apps = AppPasswords::new(
        Arc::new(store.clone()),
        b"test-master-key",
        Arc::new(|| 1_700_000_000_000),
    );
    let app = engine_api_opensubsonic::router(core.clone(), apps.clone());
    World {
        app,
        store,
        core,
        apps,
        root,
        alice,
        bob,
        carl,
        lib: lib.id,
        artist: ids[0],
        safe: ids[1],
        hidden: ids[2],
        song1: ids[3],
        song2: ids[4],
        secret_song: ids[5],
        flac,
    }
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `subsonic-response` object of a JSON answer.
    pub fn json(&self) -> Value {
        let v: Value = serde_json::from_slice(&self.body).unwrap_or(Value::Null);
        v["subsonic-response"].clone()
    }
}

impl World {
    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Resp {
        self.send_from("192.168.1.20", method, uri, headers, body)
            .await
    }

    /// The same call from another address.
    pub async fn send_from(
        &self,
        ip: &str,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Resp {
        let mut b = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let mut req = b.body(Body::from(body.unwrap_or_default())).unwrap();
        req.extensions_mut()
            .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        Resp {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.unwrap().to_bytes().to_vec(),
        }
    }

    pub async fn get(&self, uri: &str) -> Resp {
        self.send(Method::GET, uri, &[], None).await
    }

    /// A JSON call as `user` with the plain password.
    pub async fn call(&self, user: &str, rest: &str) -> Value {
        let sep = if rest.contains('?') { '&' } else { '?' };
        let uri = format!("/rest/{rest}{sep}u={user}&p={PASSWORD}&v=1.16.1&c=test&f=json");
        let r = self.get(&uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        r.json()
    }

    /// An album of the band with these songs (files in `Safe Album`, the first is `fname`): the
    /// ids of the album and of its songs. The album has a year and no genre, the songs no year.
    pub fn add_songs(&self, album: &str, year: i32, songs: &[&str], fname: &str) -> Vec<Id> {
        let dir = DirRef {
            library: self.lib,
            abs_path: self.root.join("Band/Safe Album"),
        };
        let mut a = container(
            self.lib,
            ItemKind::Album,
            album,
            Some(ParentRef::Existing(self.artist)),
        );
        a.year = Some(year);
        let mut rows = vec![a];
        for (n, title) in songs.iter().enumerate() {
            let file = match n {
                0 => fname.to_owned(),
                n => format!("{n} {fname}"),
            };
            rows.push(track(self.lib, &dir, 0, title, n as u32 + 1, &file, 5));
        }
        ItemRepo::upsert_batch(&self.store, rows).unwrap()
    }

    /// Writes who sings a song into its tags.
    pub fn tag_artist(&self, song: Id, artist: &str) {
        let row = ItemRepo::by_id(&self.store, song).unwrap().unwrap();
        FileRepo::set_probe(
            &self.store,
            row.files[0].id,
            Tier1Info {
                container: "flac".into(),
                duration_ms: Some(200_000),
                bitrate: Some(900_000),
                streams: vec![],
                tags: Some(MusicTags {
                    artist: Some(artist.into()),
                    ..MusicTags::default()
                }),
            },
        )
        .unwrap();
    }

    /// An app password for a user; its secret.
    pub fn app_password(&self, user: Id) -> String {
        self.apps.create(user, "Test App").unwrap().1
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The names (`name` or `title`) of a JSON list.
pub fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|a| {
            a.iter()
                .map(|i| {
                    i["name"]
                        .as_str()
                        .or_else(|| i["title"].as_str())
                        .unwrap_or("")
                        .to_owned()
                })
                .collect()
        })
        .unwrap_or_default()
}
