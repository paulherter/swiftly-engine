//! What a person may not see or receive reaches them by no way: not the list, not the count, not the
//! stream, not the events socket, not a push. A real server with a small stand-in for the relay.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use engine_domain::follow::ArtistFollowRepo;
use engine_domain::meta::{MetaPatch, MetaRepo};
use engine_domain::notice::{NewNotice, NoticePref, NoticeRepo};
use engine_domain::requests::{
    Request, RequestKind, RequestPerm, RequestRepo, RequestRights, RequestState, TitleRatingRepo,
};
use engine_domain::{
    Confidence, Event, EventSink, Id, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo,
    NewLibrary, NotifyEvent, ParentRef, Policy, Provider, ScanState, SettingRepo, UnratedItem,
    UserRepo,
};
use engine_notify::envelope;
use engine_server::{App, Config, boot_with_key, default_scanner};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::livetv::{call, login};
use super::notice_push::{
    GRACE, PHONE, Seen, TITLE, config, film_is_there, hand_over, login_as, ok, register, stand_in,
    until,
};
use super::selfupdate_check::{NEWER, serve_fake};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A server with an administrator, a second person whose phone takes pushes, and the relay's list.
pub(super) struct Lab {
    pub(super) app: App,
    pub(super) admin: String,
    pub(super) kid: Id,
    /// The kid's sign-in, its phone and that phone's token.
    pub(super) session: String,
    phone: String,
    token: String,
    engine: [u8; 32],
    seen: Seen,
    _tmp: tempfile::TempDir,
}

pub(super) async fn lab() -> Lab {
    lab_from(|c| c).await
}

async fn lab_from(change: impl FnOnce(Config) -> Config) -> Lab {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = change(config(tmp.path()));
    let app = boot_with_key(&cfg, default_scanner(), None);
    app.store().unwrap().nothing_unread();
    app.start_background();
    let (_, admin) = login(&app.router).await;
    let (url, seen) = stand_in().await;
    ok(
        &app,
        Method::PUT,
        "/admin/notice-relay",
        &admin,
        Some(json!({"url": url})),
    )
    .await;
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&admin),
        Some(json!({"name": "kid", "password": "battery staple"})),
    )
    .await;
    assert!(st.is_success(), "{st} {v}");
    let kid = UserRepo::by_name(app.store().unwrap(), "kid")
        .unwrap()
        .unwrap()
        .id;
    let (st, session) = login_as(&app, "kid", "battery staple", "kid-phone").await;
    assert_eq!(st, StatusCode::OK);
    let (phone, token, engine, _) = register(&app, &session).await;
    hand_over(&app, &session, &phone, "kid").await;
    Lab {
        app,
        admin,
        kid,
        session,
        phone,
        token,
        engine,
        seen,
        _tmp: tmp,
    }
}

impl Lab {
    pub(super) fn policy(&self, f: impl FnOnce(&mut Policy)) {
        let s = self.app.store().unwrap();
        let mut p = UserRepo::get(s, self.kid).unwrap().unwrap().policy;
        f(&mut p);
        UserRepo::set_policy(s, self.kid, p).unwrap();
    }

    pub(super) fn library(&self, name: &str, kind: LibraryKind) -> Id {
        let root = self._tmp.path().join("shelves").join(name);
        std::fs::create_dir_all(&root).unwrap();
        LibraryRepo::create(
            self.app.store().unwrap(),
            NewLibrary {
                name: name.into(),
                kind,
                roots: vec![root],
                language: None,
                country: None,
                music_enabled: kind == LibraryKind::Music,
                now: 1,
            },
        )
        .unwrap()
        .id
    }

    /// A title of the library; `tmdb` ties it to the request of the same number.
    pub(super) fn title(
        &self,
        library: Id,
        kind: ItemKind,
        name: &str,
        parent: Option<Id>,
        tmdb: u8,
    ) -> Id {
        ItemRepo::upsert_batch(
            self.app.store().unwrap(),
            vec![ItemUpsert {
                library,
                kind,
                parent: parent.map(ParentRef::Existing),
                existing: None,
                logical_key: format!("{kind:?}:{name}"),
                content_key: format!("{kind:?}:{name}"),
                title: name.into(),
                original_title: None,
                sort_title: name.to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: if tmdb > 0 {
                    vec![(Provider::Tmdb, tmdb.to_string())]
                } else {
                    vec![]
                },
                files: vec![],
            }],
        )
        .unwrap()[0]
    }

    /// A song with a file that is on no disk.
    pub(super) fn song(&self, library: Id, name: &str) -> Id {
        ItemRepo::upsert_batch(
            self.app.store().unwrap(),
            vec![ItemUpsert {
                library,
                kind: ItemKind::Track,
                parent: None,
                existing: None,
                logical_key: format!("song:{name}"),
                content_key: format!("song:{name}"),
                title: name.into(),
                original_title: None,
                sort_title: name.to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![engine_domain::FileUpsert {
                    dir: engine_domain::DirRef {
                        library,
                        abs_path: format!("/nowhere/{name}").into(),
                    },
                    name: format!("{name}.flac"),
                    size: 10,
                    mtime_ns: 20,
                    created_ms: None,
                    inode: None,
                    kind: engine_domain::FileKind::Audio,
                    part_no: None,
                    version_label: None,
                    probe_tier: 0,
                    media: None,
                    existing_file: None,
                }],
            }],
        )
        .unwrap()[0]
    }

    pub(super) fn meta(&self, item: Id, rating: &str, tag: Option<&str>) {
        let patch = MetaPatch {
            official_rating: (!rating.is_empty()).then(|| rating.to_owned()),
            tags: tag.map(|t| vec![t.to_owned()]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(self.app.store().unwrap(), item, patch, 1).unwrap();
    }

    fn hub(&self) -> &engine_hub::Hub {
        self.app.core.as_ref().unwrap().hub()
    }

    fn rights(&self, perm: RequestPerm) {
        let r = RequestRights {
            perm,
            ..RequestRights::default()
        };
        let key = format!("requests.rights.{}", self.kid);
        let v = serde_json::to_value(r).unwrap();
        SettingRepo::set(self.app.store().unwrap(), &key, v, 1).unwrap();
    }

    /// Somebody else asks for a film.
    fn ask(&self, n: u8) {
        let alice = UserRepo::by_name(self.app.store().unwrap(), "alice");
        self.ask_as(alice.unwrap().unwrap().id, n);
    }

    fn ask_as(&self, owner: Id, n: u8) {
        let s = self.app.store().unwrap();
        let id = Id::from_bytes([n; 16]);
        RequestRepo::insert(
            s,
            &Request {
                id,
                user_id: owner,
                kind: RequestKind::Movie,
                is_4k: false,
                tmdb_id: Some(i64::from(n)),
                tvdb_id: None,
                title: TITLE.into(),
                year: None,
                poster: None,
                state: RequestState::Pending,
                approved_by: None,
                arr_service_id: None,
                arr_id: None,
                profile_id: None,
                root_folder: None,
                tags: vec![],
                series_type: None,
                language_profile_id: None,
                progress: None,
                created_at: 1,
                updated_at: 1,
                error: None,
                seasons: vec![],
            },
        )
        .unwrap();
        self.hub().emit(Event::RequestChanged { request: id });
    }

    /// A scan brought these titles.
    fn scanned(&self, added: Vec<Id>) {
        self.hub().emit(Event::LibraryChanged {
            added,
            updated: vec![],
            removed: vec![],
        });
        self.hub().emit(Event::ScanProgress {
            library: Id::from_bytes([0; 16]),
            state: ScanState::Done {
                stats: Default::default(),
            },
            searchable: true,
        });
    }

    /// The ids of the bell, checked against the count and the catching up with `after`.
    pub(super) async fn bell(&self) -> Vec<i64> {
        let ids = |v: &Value| -> Vec<i64> {
            let rows = v["notices"].as_array().unwrap();
            rows.iter().map(|n| n["id"].as_i64().unwrap()).collect()
        };
        let v = ok(&self.app, Method::GET, "/me/notices", &self.session, None).await;
        let mut newest = ids(&v);
        assert_eq!(v["unread"], newest.len(), "the count tells of a hidden one");
        let v = ok(
            &self.app,
            Method::GET,
            "/me/notices/unread-count",
            &self.session,
            None,
        )
        .await;
        assert_eq!(v["unread"], newest.len());
        newest.reverse();
        let v = ok(
            &self.app,
            Method::GET,
            "/me/notices?after=0",
            &self.session,
            None,
        )
        .await;
        assert_eq!(ids(&v), newest);
        newest
    }

    fn rows(&self) -> usize {
        NoticeRepo::list_recent(self.app.store().unwrap(), self.kid, 99)
            .unwrap()
            .len()
    }

    /// The requests whose notice came to the phone.
    fn pushed(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .map(|(_, b)| {
                let t = envelope::open(&PHONE, &self.engine, &self.phone, &b["blob"].to_string());
                let v: Value = serde_json::from_str(&t.unwrap()).unwrap();
                v["requestId"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// `home`: the server sees the caller's address, else it counts as far away.
    async fn serve(&self, home: bool) -> SocketAddr {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let r = self.app.router.clone();
        tokio::spawn(async move {
            if home {
                axum::serve(l, r.into_make_service_with_connect_info::<SocketAddr>()).await
            } else {
                axum::serve(l, r).await
            }
        });
        addr
    }

    async fn stream(&self, addr: SocketAddr) -> Result<Ws, u16> {
        let mut req = format!("ws://{addr}/swiftly/v1/me/notices/stream?after=0")
            .into_client_request()
            .unwrap();
        let bearer = format!("Bearer {}", self.token).parse().unwrap();
        req.headers_mut().insert("authorization", bearer);
        match tokio_tungstenite::connect_async(req).await {
            Ok((mut ws, _)) => {
                assert_eq!(next(&mut ws, 5).await.unwrap()["type"], "welcome");
                Ok(ws)
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
            Err(e) => panic!("{e}"),
        }
    }

    async fn socket(&self, addr: SocketAddr) -> Ws {
        let (mut ws, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/swiftly/v1/events"))
                .await
                .unwrap();
        let hello = json!({"type": "hello", "token": self.session, "topics": ["notices"]});
        ws.send(Message::Text(hello.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next(&mut ws, 5).await.unwrap()["type"], "welcome");
        ws
    }
}

/// The next message but the heartbeat; `{"close": code}` at the end; `None` after `secs` of silence.
async fn next(ws: &mut Ws, secs: u64) -> Option<Value> {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(secs), ws.next())
            .await
            .ok()?;
        match m {
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] != "heartbeat" && v["type"] != "ping" {
                    return Some(v);
                }
            }
            Some(Ok(Message::Close(f))) => {
                return Some(json!({"close": f.map(|f| u16::from(f.code))}));
            }
            Some(Ok(_)) => {}
            _ => return Some(json!({"close": null})),
        }
    }
}

/// Four films that every rule closes one way, and the open film 5.
fn films(l: &Lab) -> Id {
    let films = l.library("Films", LibraryKind::Movies);
    let locked = l.library("Locked", LibraryKind::Movies);
    let film = |lib, n: u8, rating: &str, tag| {
        let i = l.title(lib, ItemKind::Movie, &format!("Film {n}"), None, n);
        l.meta(i, rating, tag);
    };
    film(locked, 1, "FSK 6", None);
    film(films, 2, "FSK 18", None);
    film(films, 3, "FSK 6", Some("horror"));
    film(films, 4, "", None);
    film(films, 5, "FSK 6", None);
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![films];
        p.parental_rating = Some("FSK 12".into());
        p.blocked_tags = vec!["horror".into()];
        p.block_unrated_items = vec![UnratedItem::Movie];
    });
    films
}

/// The open film is the first word, though four closed ones came before it.
#[tokio::test(flavor = "multi_thread")]
async fn the_stream_says_nothing_about_a_closed_title() {
    let l = lab().await;
    films(&l);
    let mut stream = l.stream(l.serve(true).await).await.unwrap();
    for n in 1..=5 {
        film_is_there(&l.app, &l.admin, l.kid, n).await;
    }
    let a = next(&mut stream, 5).await.unwrap();
    assert_eq!(
        a["notice"]["requestId"],
        Id::from_bytes([5; 16]).to_string()
    );
    assert_eq!(next(&mut stream, 1).await, None);
    l.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_events_socket_says_nothing_about_a_closed_title() {
    let l = lab().await;
    films(&l);
    let mut socket = l.socket(l.serve(true).await).await;
    for n in 1..=5 {
        film_is_there(&l.app, &l.admin, l.kid, n).await;
    }
    let said = next(&mut socket, 5).await.unwrap();
    let rows = NoticeRepo::list_recent(l.app.store().unwrap(), l.kid, 99).unwrap();
    let open = rows
        .iter()
        .find(|n| n.request_id == Some(Id::from_bytes([5; 16])))
        .map(|n| n.id);
    assert_eq!(said, json!({"type": "notice_added", "id": open}));
    assert_eq!(next(&mut socket, 1).await, None);
    l.app.close();
}

/// Nobody read the NFO file of the film yet: a person with limits hears of it once that is done.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_about_an_unread_title_waits_for_people_with_limits() {
    let l = lab().await;
    let lib = l.library("Films", LibraryKind::Movies);
    let film = l.title(lib, ItemKind::Movie, "Film 1", None, 1);
    let store = l.app.store().unwrap();
    let raw = film.as_bytes().to_vec();
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute("INSERT INTO item_unread(item_id) VALUES (?1)", [raw])
                .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    film_is_there(&l.app, &l.admin, l.kid, 1).await;
    until("the row", || (l.rows() == 1).then_some(())).await;
    assert_eq!(l.bell().await.len(), 1, "no limits");
    l.policy(|p| p.blocked_tags = vec!["horror".into()]);
    assert_eq!(l.bell().await, [0i64; 0]);
    let read = vec![(film, engine_domain::FirstRead::default())];
    MetaRepo::first_read(store, read).unwrap();
    assert_eq!(l.bell().await.len(), 1);
    l.app.close();
}

/// Every rule that closes a title, before the notice is written and afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_title_is_in_no_list_and_returns_when_it_is_open_again() {
    let l = lab().await;
    let films = films(&l);
    let open = |p: &mut Policy| {
        p.enable_all_folders = true;
        p.parental_rating = None;
        p.blocked_tags.clear();
        p.block_unrated_items.clear();
    };
    for n in 1..=5 {
        film_is_there(&l.app, &l.admin, l.kid, n).await;
    }
    until("the rows", || (l.rows() == 5).then_some(())).await;
    assert_eq!(l.bell().await.len(), 1);

    // Each rule alone, over rows that are there: gone, and back.
    l.policy(open);
    let all = l.bell().await;
    assert_eq!(all.len(), 5, "nothing was thrown away");
    type Rule<'a> = (&'a str, Box<dyn Fn(&mut Policy) + 'a>, usize);
    let rules: Vec<Rule<'_>> = vec![
        (
            "library",
            Box::new(|p| {
                p.enable_all_folders = false;
                p.enabled_folders = vec![films];
            }),
            1,
        ),
        // An age limit alone hides the unrated one as well.
        (
            "age",
            Box::new(|p| p.parental_rating = Some("FSK 12".into())),
            2,
        ),
        (
            "tag",
            Box::new(|p| p.blocked_tags = vec!["Horror".into()]),
            1,
        ),
        (
            "unrated",
            Box::new(|p| p.block_unrated_items = vec![UnratedItem::Movie]),
            1,
        ),
    ];
    for (what, rule, hidden) in rules {
        l.policy(&*rule);
        assert_eq!(l.bell().await.len(), 5 - hidden, "{what}");
        // What a person never saw is not read either.
        l.policy(open);
        assert_eq!(l.bell().await, all, "{what}: opened again");
    }
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![films];
    });
    ok(
        &l.app,
        Method::POST,
        "/me/notices/read",
        &l.session,
        Some(json!({"all": true})),
    )
    .await;
    l.policy(open);
    let v = ok(
        &l.app,
        Method::GET,
        "/me/notices/unread-count",
        &l.session,
        None,
    )
    .await;
    assert_eq!(v["unread"], 1, "the hidden one was not read");
    l.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn followers_hear_only_of_what_they_may_see() {
    let l = lab().await;
    let s = l.app.store().unwrap();
    let music = l.library("Music", LibraryKind::Music);
    let locked = l.library("Locked", LibraryKind::Music);
    let band = l.title(music, ItemKind::Artist, "Band", None, 0);
    let secret = l.title(locked, ItemKind::Artist, "Secret", None, 0);
    for a in [band, secret] {
        ArtistFollowRepo::follow(s, l.kid, a, 1).unwrap();
    }
    let first = l.title(music, ItemKind::Album, "Blocked", Some(band), 0);
    l.meta(first, "", Some("explicit"));
    let second = l.title(music, ItemKind::Album, "Fine", Some(band), 0);
    let third = l.title(locked, ItemKind::Album, "Hidden", Some(secret), 0);
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![music];
        p.blocked_tags = vec!["explicit".into()];
    });
    l.scanned(vec![third, first, second]);
    until("the row", || (l.rows() > 0).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(l.rows(), 1);
    let v = ok(&l.app, Method::GET, "/me/notices", &l.session, None).await;
    let args = &v["notices"][0]["args"];
    assert_eq!(
        (&args["title"], &args["count"]),
        (&json!("Fine"), &json!(1))
    );
    // The album the notice names closes: so does the notice, though the artist stays open.
    l.meta(second, "", Some("explicit"));
    assert_eq!(l.bell().await, [0i64; 0]);
    // Gone from the library: nothing speaks of it any more.
    l.meta(second, "", Some("nice"));
    assert_eq!(l.bell().await.len(), 1);
    ItemRepo::mark_missing(s, &[second], 5).unwrap();
    assert_eq!(l.bell().await, [0i64; 0]);
    l.app.close();
}

/// Their own request of a title the library does not have, declined before the age limit came: above the
/// limit or without a known rating it is in no list and no count, and back without the limit.
#[tokio::test(flavor = "multi_thread")]
async fn an_age_limit_hides_the_notice_of_an_older_request() {
    let l = lab().await;
    let s = l.app.store().unwrap();
    for (n, rating) in [(1, Some("18")), (2, Some("6")), (3, None)] {
        l.ask_as(l.kid, n);
        if let Some(r) = rating {
            TitleRatingRepo::set_rating(s, RequestKind::Movie, i64::from(n), r).unwrap();
        }
        let row = NewNotice {
            user_id: l.kid,
            event: NotifyEvent::RequestDeclined,
            item_id: None,
            request_id: Some(Id::from_bytes([n; 16])),
            issue_id: None,
            args: json!({"title": TITLE}),
            created_at: 1,
        };
        NoticeRepo::insert(s, &row).unwrap().unwrap();
    }
    let all = l.bell().await;
    assert_eq!(all.len(), 3);
    l.policy(|p| p.parental_rating = Some("FSK 12".into()));
    assert_eq!(l.bell().await, [all[1]]);
    l.policy(|p| p.parental_rating = None);
    assert_eq!(l.bell().await, all);
    l.app.close();
}

/// Rows from before the album's id was kept: whoever has no limits still sees them, anybody else not.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_album_notice_shows_to_who_may_see_everything() {
    let l = lab().await;
    let music = l.library("Music", LibraryKind::Music);
    let band = l.title(music, ItemKind::Artist, "Band", None, 0);
    let row = NewNotice {
        user_id: l.kid,
        event: NotifyEvent::NewAlbum,
        item_id: Some(band),
        request_id: None,
        issue_id: None,
        args: json!({"artist": "Band", "title": "Old", "count": 1}),
        created_at: 1,
    };
    NoticeRepo::insert(l.app.store().unwrap(), &row).unwrap();
    assert_eq!(l.bell().await.len(), 1);
    l.policy(|p| p.blocked_tags = vec!["explicit".into()]);
    assert_eq!(l.bell().await, [0i64; 0]);
    l.app.close();
}

/// The same for a series: only its open episodes count, and none of a series that is closed.
#[tokio::test(flavor = "multi_thread")]
async fn viewers_hear_only_of_episodes_they_may_see() {
    let l = lab().await;
    let shows = l.library("Shows", LibraryKind::Shows);
    let locked = l.library("Locked", LibraryKind::Shows);
    let core = l.app.core.as_ref().unwrap();
    let me = core.authenticate(&l.session, None).unwrap();
    let series = |library, name: &str| {
        let s = l.title(library, ItemKind::Series, name, None, 0);
        core.set_favorite(&me, s, true).unwrap();
        let season = l.title(library, ItemKind::Season, &format!("{name} 1"), Some(s), 0);
        (s, season)
    };
    let (open, season) = series(shows, "Open");
    let (_, hidden) = series(locked, "Hidden");
    let episode =
        |library, name: &str, season| l.title(library, ItemKind::Episode, name, Some(season), 0);
    let fine = episode(shows, "Fine", season);
    let blocked = episode(shows, "Blocked", season);
    l.meta(blocked, "", Some("horror"));
    let other = episode(locked, "Other", hidden);
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![shows];
        p.blocked_tags = vec!["horror".into()];
    });
    l.scanned(vec![other, blocked, fine]);
    until("the row", || (l.rows() > 0).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(l.rows(), 1);
    let v = ok(&l.app, Method::GET, "/me/notices", &l.session, None).await;
    let n = &v["notices"][0];
    assert_eq!(
        (&n["itemId"], &n["args"]["count"]),
        (&json!(open), &json!(1))
    );
    // The series closes: its notice is hidden with it.
    l.meta(open, "", Some("horror"));
    assert_eq!(l.bell().await, [0i64; 0]);
    l.app.close();
}

/// The right to manage requests is taken away after the notice was written.
#[tokio::test(flavor = "multi_thread")]
async fn who_no_longer_manages_requests_hears_of_none() {
    let l = lab().await;
    let s = l.app.store().unwrap();
    l.rights(RequestPerm::MANAGE_REQUESTS);
    l.policy(|p| p.is_administrator = false);
    l.ask(1);
    until("the row", || (l.rows() == 1).then_some(())).await;
    assert_eq!(l.bell().await.len(), 1);
    l.rights(RequestPerm::REQUEST | RequestPerm::REQUEST_VIEW);
    assert_eq!(l.bell().await, [0i64; 0]);
    l.rights(RequestPerm::MANAGE_REQUESTS);
    assert_eq!(l.bell().await.len(), 1);
    // The request itself is gone: nobody knows whose title that was.
    RequestRepo::delete(s, Id::from_bytes([1; 16])).unwrap();
    assert_eq!(l.bell().await, [0i64; 0]);
    l.app.close();
}

/// The open film goes to the phone, the closed ones do not.
#[tokio::test(flavor = "multi_thread")]
async fn no_push_about_a_closed_title() {
    let l = lab().await;
    films(&l);
    for n in 1..=5 {
        film_is_there(&l.app, &l.admin, l.kid, n).await;
    }
    until("the push of the open one", || {
        (!l.pushed().is_empty()).then_some(())
    })
    .await;
    tokio::time::sleep(GRACE).await;
    let open = Id::from_bytes([5; 16]).to_string();
    assert_eq!(l.pushed(), [open]);
    l.app.close();
}

/// A push that waits is asked again: closed in the grace time, it stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_that_closes_while_its_push_waits_does_not_go_out() {
    let l = lab().await;
    let films = l.library("Films", LibraryKind::Movies);
    l.title(films, ItemKind::Movie, "Film 1", None, 1);
    film_is_there(&l.app, &l.admin, l.kid, 1).await;
    until("the row", || (l.rows() == 1).then_some(())).await;
    l.policy(|p| p.enable_all_folders = false);
    tokio::time::sleep(GRACE).await;
    assert_eq!(l.pushed(), [""; 0]);
    l.app.close();
}

/// The right to manage requests goes while the push waits. Another manager's phone would get it: the
/// same request with the right kept arrives.
#[tokio::test(flavor = "multi_thread")]
async fn no_push_about_requests_to_who_lost_the_right() {
    for kept in [false, true] {
        let l = lab().await;
        let pref = NoticePref {
            event: NotifyEvent::RequestPending,
            inbox: true,
            alert: true,
        };
        l.app.store().unwrap().set_prefs(l.kid, &[pref]).unwrap();
        l.rights(RequestPerm::MANAGE_REQUESTS);
        l.ask(1);
        until("the row", || (l.rows() == 1).then_some(())).await;
        if !kept {
            l.rights(RequestPerm::REQUEST | RequestPerm::REQUEST_VIEW);
        }
        tokio::time::sleep(GRACE).await;
        assert_eq!(l.pushed().len(), usize::from(kept));
        l.app.close();
    }
}

/// The stream asks what every other request asks: may this person use the server from there?
#[tokio::test(flavor = "multi_thread")]
async fn the_stream_is_closed_to_who_may_not_come_from_outside() {
    let l = lab().await;
    let (home, away) = (l.serve(true).await, l.serve(false).await);
    let mut far = l.stream(away).await.unwrap();
    let mut near = l.stream(home).await.unwrap();
    l.policy(|p| p.enable_remote_access = false);
    assert_eq!(l.stream(away).await.err(), Some(403));
    film_is_there(&l.app, &l.admin, l.kid, 1).await;
    assert_eq!(next(&mut near, 5).await.unwrap()["type"], "notice");
    assert_eq!(next(&mut far, 5).await.unwrap(), json!({"close": 4003}));
    l.app.close();
}

/// An open stream delivers nothing after the end of the sign-in or the account, not even until the
/// next heartbeat.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_stream_is_silent_after_the_sign_out_and_for_a_disabled_account() {
    for end in ["sign-out", "disabled"] {
        let l = lab().await;
        let addr = l.serve(true).await;
        let mut ws = l.stream(addr).await.unwrap();
        film_is_there(&l.app, &l.admin, l.kid, 1).await;
        assert_eq!(next(&mut ws, 5).await.unwrap()["type"], "notice");
        if end == "disabled" {
            l.policy(|p| p.is_disabled = true);
        } else {
            let (st, _) = call(
                &l.app.router,
                Method::POST,
                "/swiftly/v1/auth/logout",
                Some(&l.session),
                None,
            )
            .await;
            assert_eq!(st, StatusCode::NO_CONTENT);
        }
        film_is_there(&l.app, &l.admin, l.kid, 2).await;
        assert_eq!(
            next(&mut ws, 5).await.unwrap(),
            json!({"close": 4003}),
            "{end}"
        );
        l.app.close();
    }
}

/// The database cannot say who somebody is for a moment: nothing goes out, nothing is thrown away
/// and no app hears that it was signed out.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_error_means_not_now() {
    let l = lab().await;
    let s = l.app.store().unwrap();
    let addr = l.serve(true).await;
    let mut ws = l.stream(addr).await.unwrap();
    let kid = l.kid.as_bytes().to_vec();
    let policy = |new: Option<String>| -> String {
        let kid = kid.clone();
        s.db()
            .write_blocking(move |tx| {
                let c = tx.conn();
                let old = c
                    .query_row("SELECT policy FROM user WHERE id = ?1", [&kid], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap();
                if let Some(new) = new {
                    c.execute(
                        "UPDATE user SET policy = ?2 WHERE id = ?1",
                        rusqlite::params![kid, new],
                    )
                    .unwrap();
                }
                Ok(old)
            })
            .unwrap()
    };
    film_is_there(&l.app, &l.admin, l.kid, 1).await;
    until("the row", || (l.rows() == 1).then_some(())).await;
    assert_eq!(next(&mut ws, 5).await.unwrap()["type"], "notice");
    let whole = policy(Some("{".into()));
    assert!(UserRepo::get(s, l.kid).is_err(), "the read fails");
    // The stream is woken and asks.
    let row = NewNotice {
        user_id: l.kid,
        event: NotifyEvent::Test,
        item_id: None,
        request_id: None,
        issue_id: None,
        args: json!({}),
        created_at: 1,
    };
    let second = NoticeRepo::insert(s, &row).unwrap().unwrap().id;
    let wake = || {
        l.hub().emit(Event::NoticeAdded {
            user: l.kid,
            notice: second,
        });
    };
    wake();
    let (st, _) = call(
        &l.app.router,
        Method::GET,
        "/swiftly/v1/me/devices/self",
        Some(&l.token),
        None,
    )
    .await;
    assert!(st.is_server_error(), "{st}: not signed out");
    assert_eq!(l.stream(addr).await.err(), Some(st.as_u16()));
    tokio::time::sleep(GRACE).await;
    assert_eq!(l.pushed(), [""; 0]);
    assert!(
        s.next_push_after(i64::MIN).unwrap().is_some(),
        "it still waits"
    );
    assert_eq!(next(&mut ws, 1).await, None, "silent, not closed");
    policy(Some(whole));
    wake();
    assert_eq!(next(&mut ws, 5).await.unwrap()["notice"]["id"], second);
    l.app.close();
}

/// "A new version is there" is for administrators, also after somebody gained or lost that right.
#[tokio::test(flavor = "multi_thread")]
async fn only_administrators_hear_of_a_new_version() {
    let l = lab().await;
    NoticeRepo::insert(
        l.app.store().unwrap(),
        &NewNotice {
            user_id: l.kid,
            event: NotifyEvent::UpdateAvailable,
            item_id: None,
            request_id: None,
            issue_id: None,
            args: json!({"version": "9.9.9"}),
            created_at: 1,
        },
    )
    .unwrap();
    assert!(l.bell().await.is_empty());
    l.policy(|p| p.is_administrator = true);
    assert_eq!(l.bell().await.len(), 1);
    l.policy(|p| p.is_administrator = false);
    assert!(l.bell().await.is_empty());
}

/// The phone hears of a new version like the bell: administrators only, and only those who switched
/// its alert on.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_goes_to_the_phones_of_administrators_who_want_it() {
    for (admin, wanted, kept) in [
        (true, true, true),
        (true, true, false),
        (true, false, true),
        (false, true, true),
    ] {
        let (releases, _fake) = serve_fake(NEWER).await;
        let l = lab_from(|c| Config {
            update_source: Some(releases),
            ..c
        })
        .await;
        if wanted {
            let pref = NoticePref {
                event: NotifyEvent::UpdateAvailable,
                inbox: true,
                alert: true,
            };
            l.app.store().unwrap().set_prefs(l.kid, &[pref]).unwrap();
        }
        l.policy(|p| p.is_administrator = admin);
        l.app.updates().unwrap().check(false).await;
        // The first administrator hears of it in every case.
        let s = l.app.store().unwrap();
        let first = UserRepo::by_name(s, "alice").unwrap().unwrap().id;
        until("the first administrator's row", || {
            (!NoticeRepo::list_recent(s, first, 9).unwrap().is_empty()).then_some(())
        })
        .await;
        if admin {
            until("the row", || (l.rows() == 1).then_some(())).await;
        }
        if !kept {
            l.policy(|p| p.is_administrator = false);
        }
        tokio::time::sleep(GRACE).await;
        let pushed = l.seen.lock().unwrap().len();
        assert_eq!(pushed, usize::from(admin && wanted && kept));
        assert_eq!(l.rows(), usize::from(admin));
        l.app.close();
    }
}

/// A version that does not run and a chosen way back from one: both stand on the status page, which is
/// for administrators. Neither rings a bell or a phone, and only the first one is a warning.
#[tokio::test(flavor = "multi_thread")]
async fn a_way_back_stands_on_the_status_page_and_alarms_no_phone() {
    for (gone_back, id, severity) in [
        (false, "update_rolled_back", "warning"),
        (true, "update_undone", "info"),
    ] {
        let l = lab_from(|c| Config {
            rolled_back: Some("9.9.9".into()),
            gone_back,
            ..c
        })
        .await;
        let v = ok(&l.app, Method::GET, "/system/health", &l.admin, None).await;
        let of_updates: Vec<_> = v["problems"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["id"].as_str().unwrap().starts_with("update_"))
            .map(|p| (p["id"].as_str().unwrap(), p["severity"].as_str().unwrap()))
            .collect();
        assert_eq!(of_updates, [(id, severity)]);
        let (st, _) = call(
            &l.app.router,
            Method::GET,
            "/swiftly/v1/system/health",
            Some(&l.session),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        // The person with the phone manages the server too.
        l.policy(|p| p.is_administrator = true);
        tokio::time::sleep(GRACE).await;
        assert!(l.bell().await.is_empty());
        assert!(l.seen.lock().unwrap().is_empty());
        l.app.close();
    }
}

/// Every notice about a title says which, whenever it was written: its page and its picture hang on it.
#[tokio::test(flavor = "multi_thread")]
async fn notices_say_what_they_are_about_the_old_ones_too() {
    use engine_domain::music_requests::{MusicRequest, MusicRequestKind, MusicRequestRepo};
    let l = lab().await;
    let s = l.app.store().unwrap();
    let films = l.library("Films", LibraryKind::Movies);
    let here = l.title(films, ItemKind::Movie, "Here", None, 1);
    let picture = engine_domain::ImageRow {
        id: Id::from_bytes([77; 16]),
        owner: engine_domain::ImageOwner::Item,
        owner_id: here,
        kind: "primary".into(),
        idx: 0,
        source: "local".into(),
        path: "/x.jpg".into(),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: "one".into(),
        fetched_at: 1,
    };
    engine_domain::ImageRepo::set(s, picture).unwrap();
    l.ask_as(l.kid, 1);
    l.ask_as(l.kid, 2);
    s.db()
        .write_blocking(|tx| {
            tx.conn()
                .execute("UPDATE request SET poster = '/p.jpg'", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    let mbid = |n: u8| format!("{n:08}-0000-4000-8000-000000000000");
    for (n, kind) in [
        (3, MusicRequestKind::Album),
        (4, MusicRequestKind::Artist),
        (5, MusicRequestKind::Track),
    ] {
        MusicRequestRepo::insert_unique(
            s,
            &MusicRequest {
                id: Id::from_bytes([n; 16]),
                user_id: l.kid,
                kind,
                mbid: mbid(n),
                title: "T".into(),
                artist: None,
                state: RequestState::Failed,
                approved_by: None,
                created_at: 1,
                updated_at: 1,
                error: None,
            },
        )
        .unwrap();
    }
    let music = l.library("Music", LibraryKind::Music);
    let band = l.title(music, ItemKind::Artist, "Band", None, 0);
    let first = l.title(music, ItemKind::Album, "First", Some(band), 0);
    let row = |event, n: Option<u8>, item_id, args: Value| {
        let row = NewNotice {
            user_id: l.kid,
            event,
            item_id,
            request_id: n.map(|n| Id::from_bytes([n; 16])),
            issue_id: None,
            args,
            created_at: 1,
        };
        NoticeRepo::insert(s, &row).unwrap().unwrap();
    };
    use NotifyEvent as E;
    row(E::RequestAvailable, Some(1), None, json!({}));
    row(E::RequestDeclined, Some(2), None, json!({}));
    row(E::MusicRequestFailed, Some(3), None, json!({}));
    row(E::MusicRequestFailed, Some(4), None, json!({}));
    row(E::MusicRequestFailed, Some(5), None, json!({}));
    let album = |count: u32| json!({"albumId": first.to_string(), "count": count});
    row(E::NewAlbum, None, Some(band), album(1));
    row(E::NewAlbum, None, Some(band), album(3));
    row(E::Test, None, None, json!({}));
    let v = ok(&l.app, Method::GET, "/me/notices?after=0", &l.session, None).await;
    let l2: Vec<_> = v["notices"].as_array().unwrap().iter().collect();
    let about = |n: usize| &l2[n]["about"];
    let (item, none) = (here.to_string(), Value::Null);
    assert_eq!(
        *about(0),
        json!({"kind": "movie", "itemId": item, "imageTag": "one", "tmdbId": 1, "mbid": null, "poster": "/p.jpg", "pictureUrl": null})
    );
    assert_eq!(l2[0]["itemId"], json!(item));
    assert_eq!(
        *about(1),
        json!({"kind": "movie", "itemId": null, "imageTag": null, "tmdbId": 2, "mbid": null, "poster": "/p.jpg", "pictureUrl": null})
    );
    let album = format!("/swiftly/v1/music/cover/release-group/{}", mbid(3));
    let artist = format!("/swiftly/v1/music/artist-picture/{}", mbid(4));
    for (n, kind, picture) in [
        (2, "album", json!(album)),
        (3, "artist", json!(artist)),
        (4, "track", none.clone()),
    ] {
        assert_eq!(about(n)["kind"], kind);
        assert_eq!(about(n)["pictureUrl"], picture);
        // Older apps open an `itemId` as a film.
        assert_eq!((&l2[n]["itemId"], &about(n)["itemId"]), (&none, &none));
    }
    let of = |n: usize| (about(n)["kind"].clone(), about(n)["itemId"].clone());
    assert_eq!(of(5), (json!("album"), json!(first.to_string())));
    assert_eq!(of(6), (json!("artist"), json!(band.to_string())));
    assert_eq!(*about(7), none);
    // What is closed to them is not named by its number.
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![];
    });
    let v = ok(&l.app, Method::GET, "/me/notices", &l.session, None).await;
    assert!(!v.to_string().contains(&item), "{v}");
    l.app.close();
}

/// Somebody who wanted what another person had asked for already hears it too, by the same rules as everywhere, and nobody else.
#[tokio::test(flavor = "multi_thread")]
async fn who_wanted_the_same_hears_that_it_is_here_and_a_stranger_does_not() {
    let l = lab().await;
    let s = l.app.store().unwrap();
    // Only their own requests: the right to read all of them would show the row anyway.
    l.rights(RequestPerm::REQUEST_ALL);
    let films = l.library("Films", LibraryKind::Movies);
    let arrives = |n: u8, too: bool| {
        l.title(films, ItemKind::Movie, &format!("Film {n}"), None, n);
        l.ask(n);
        let id = Id::from_bytes([n; 16]);
        if too {
            let v = json!([{"user": l.kid, "seasons": []}]);
            SettingRepo::set(s, &format!("requests.also.{id}"), v, 1).unwrap();
        }
        s.db()
            .write_blocking(move |tx| {
                tx.conn()
                    .execute(
                        "UPDATE request SET state = 'available' WHERE id = ?1",
                        [id.as_bytes()],
                    )
                    .unwrap();
                Ok(())
            })
            .unwrap();
        l.hub().emit(Event::RequestChanged { request: id });
        id
    };
    let stranger = arrives(1, false);
    let wanted = arrives(2, true);
    until("the notice of the second one", || {
        (l.rows() == 1).then_some(())
    })
    .await;
    let row = NoticeRepo::list_recent(s, l.kid, 99).unwrap().remove(0);
    assert_eq!(
        (row.event, row.request_id),
        (NotifyEvent::RequestAvailable, Some(wanted))
    );
    assert_eq!(l.bell().await, [row.id]);
    // The same row for a request they never wanted stays hidden.
    let own = |request| NewNotice {
        user_id: l.kid,
        event: NotifyEvent::RequestAvailable,
        item_id: None,
        request_id: Some(request),
        issue_id: None,
        args: json!({"title": "T"}),
        created_at: 1,
    };
    NoticeRepo::insert(s, &own(stranger)).unwrap().unwrap();
    assert_eq!((l.rows(), l.bell().await), (2, vec![row.id]));
    // Told once, also when the row was cleared away meanwhile.
    s.db()
        .write_blocking(|tx| {
            tx.conn().execute("DELETE FROM notice", []).unwrap();
            Ok(())
        })
        .unwrap();
    l.hub().emit(Event::RequestChanged { request: wanted });
    let third = arrives(3, true);
    until("the notice of the third one", || {
        (l.rows() == 1).then_some(())
    })
    .await;
    let row = NoticeRepo::list_recent(s, l.kid, 99).unwrap().remove(0);
    assert_eq!(row.request_id, Some(third));
    // A library that is closed to them hides it.
    l.policy(|p| {
        p.enable_all_folders = false;
        p.enabled_folders = vec![];
    });
    assert!(l.bell().await.is_empty());
    l.app.close();
}
