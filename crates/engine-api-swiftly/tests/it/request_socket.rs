//! The `requests` topic of `/events`: a changed request reaches its owner and everybody who may
//! read it, nobody else, and only when the socket asked for the topic.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_core::settings::Key;
use engine_db::Store;
use engine_domain::requests::{
    AvailabilityRepo, DiscoverCard, Request, RequestKind, RequestPerm, RequestRepo, RequestRights,
    RequestState, SeasonHave, TitleDetail,
};
use engine_domain::{Event, EventSink, Id};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, NewRequest, Requests, RequestsConfig};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::common::{World, get, world, world_avatars};

struct Tmdb;
impl DiscoverSource for Tmdb {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            Ok(TitleDetail {
                card: DiscoverCard {
                    kind,
                    tmdb_id: id,
                    title: format!("Title {id}"),
                    year: Some(2020),
                    poster: None,
                    overview: None,
                    rating: None,
                    release_date: None,
                },
                tvdb_id: None,
                anime: false,
                facts: Default::default(),
                page: Default::default(),
                specials: None,
                seasons: Vec::new(),
            })
        })
    }
    /// Everybody may see every title of the catalogue: what the library adds is another matter.
    fn raw(&self, _: &str, _: &[(String, String)]) -> DFut<'_, Value> {
        let of =
            json!([{"iso_3166_1": "DE", "rating": "0", "release_dates": [{"certification": "0"}]}]);
        Box::pin(async move {
            Ok(json!({"release_dates": {"results": of}, "content_ratings": {"results": of}}))
        })
    }
}

/// Keeps what the service emits; the test forwards it to the server's hub.
#[derive(Default)]
struct Sink(Mutex<Vec<Event>>);
impl EventSink for Sink {
    fn emit(&self, e: Event) {
        self.0.lock().unwrap().push(e);
    }
}

fn user_row(store: &Store, id: Id) {
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, ?2, ?3, '{}', 0)",
                    rusqlite::params![id.as_bytes().to_vec(), format!("user-{id}"), policy],
                )
                .map(|_| ())
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
}

fn rig() -> (World, Requests, Arc<Sink>) {
    let (w, svc, sink, _) = rig_with(world(), |store| Arc::new(store.clone()));
    (w, svc, sink)
}

fn rig_with(
    mut w: World,
    avail: impl FnOnce(&Store) -> Arc<dyn AvailabilityRepo>,
) -> (World, Requests, Arc<Sink>, Store) {
    let store = Store::new();
    let sink = Arc::new(Sink::default());
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: avail(&store),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::<Sink>::clone(&sink),
        clock: Arc::new(|| 1_764_633_600_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(Tmdb)),
    });
    w.core
        .settings()
        .set_string(Key::SeerrUrl, "http://wish.invalid", 1)
        .unwrap();
    for u in [w.alice, w.bob, w.root_user] {
        user_row(&store, u);
    }
    // Bob may request but not read other people's requests; the admin reads everything.
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    let mut r = RequestRights::default();
    r.revoke(RequestPerm::REQUEST_VIEW);
    svc.set_rights(&admin, Some(w.bob), &r).unwrap();
    w.app = w.app.clone().layer(axum::Extension(svc.clone()));
    (w, svc, sink, store)
}

/// A library that holds film 42 as its first item and every other one as its second.
struct Holds(Id, Id);
impl AvailabilityRepo for Holds {
    fn movie_in_library(&self, _: i64) -> engine_domain::Result<bool> {
        Ok(true)
    }
    fn series_seasons(
        &self,
        _: Option<i64>,
        _: Option<i64>,
    ) -> engine_domain::Result<Option<Vec<SeasonHave>>> {
        Ok(None)
    }
    fn library_item(&self, _: RequestKind, tmdb: i64) -> engine_domain::Result<Option<Id>> {
        Ok(Some(if tmdb == 42 { self.0 } else { self.1 }))
    }
}

/// A library by number: the titles are named here as somebody named them, not as in the catalogue.
struct Shelf(Vec<(RequestKind, i64, Vec<Id>)>);
impl AvailabilityRepo for Shelf {
    fn movie_in_library(&self, tmdb: i64) -> engine_domain::Result<bool> {
        Ok(!self.library_items(RequestKind::Movie, tmdb)?.is_empty())
    }
    fn series_seasons(
        &self,
        tmdb: Option<i64>,
        _: Option<i64>,
    ) -> engine_domain::Result<Option<Vec<SeasonHave>>> {
        let here = !self
            .library_items(RequestKind::Tv, tmdb.unwrap_or(0))?
            .is_empty();
        Ok(here.then(|| {
            vec![SeasonHave {
                season: 1,
                episodes: 2,
            }]
        }))
    }
    fn library_items(&self, kind: RequestKind, tmdb: i64) -> engine_domain::Result<Vec<Id>> {
        let found = self.0.iter().find(|x| x.0 == kind && x.1 == tmdb);
        Ok(found.map(|x| x.2.clone()).unwrap_or_default())
    }
}

/// A title of the catalogue that is here opens its page by its number, whatever it is called here, and only for who may
/// open it.
#[tokio::test]
async fn a_title_of_the_catalogue_names_its_page_here() {
    let w = world();
    let (secret, public, show) = (w.secret_movie, w.movie, w.series);
    let (movie, tv) = (RequestKind::Movie, RequestKind::Tv);
    let shelf = vec![
        (movie, 42, vec![secret]),
        (movie, 43, vec![secret, public]),
        (movie, 44, vec![public]),
        (tv, 44, vec![show]),
    ];
    let (w, _, _, _) = rig_with(w, move |_| Arc::new(Shelf(shelf)));
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let check = async |token: &str, path: &str, item: Option<Id>| {
        let v = w.send(get(path).token(token)).await.json();
        assert_eq!(v["inLibrary"], item.is_some(), "{path}: {v}");
        let named = v.get("itemId").map(|x| x.as_str().unwrap().to_owned());
        assert_eq!(named, item.map(|i| i.to_string()), "{path}: {v}");
        for hidden in [secret, public, show].iter().filter(|x| Some(**x) != item) {
            assert!(!v.to_string().contains(&hidden.to_string()), "{path}: {v}");
        }
    };
    // Bob may open one library, and the title is in two: he gets the one that is open to him.
    check(&alice, "/discover/movie/42", Some(secret)).await;
    check(&alice, "/discover/movie/43", Some(secret)).await;
    check(&alice, "/discover/movie/44", Some(public)).await;
    check(&alice, "/discover/tv/44", Some(show)).await;
    check(&alice, "/discover/movie/45", None).await;
    check(&bob, "/discover/movie/42", None).await;
    check(&bob, "/discover/movie/43", Some(public)).await;
    check(&bob, "/discover/tv/44", None).await;
    // The library rates its copy above what Alice may see now, the catalogue does not.
    for (id, rating) in [(secret, "FSK 16"), (public, "FSK 6"), (show, "FSK 16")] {
        w.repos.set_official_rating(id, Some(rating)).unwrap();
    }
    let policy = engine_domain::Policy {
        parental_rating: Some("12".into()),
        ..Default::default()
    };
    engine_domain::UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    check(&alice, "/discover/movie/42", None).await;
    check(&alice, "/discover/movie/43", Some(public)).await;
    check(&alice, "/discover/tv/44", None).await;
}

fn film(n: u8, user_id: Id, tmdb: i64, state: RequestState) -> Request {
    Request {
        id: Id::from_bytes([n; 16]),
        user_id,
        kind: RequestKind::Movie,
        is_4k: false,
        tmdb_id: Some(tmdb),
        tvdb_id: None,
        title: format!("Title {tmdb}"),
        year: Some(2020),
        poster: None,
        state,
        approved_by: None,
        arr_service_id: None,
        arr_id: None,
        profile_id: None,
        root_folder: None,
        tags: Vec::new(),
        series_type: None,
        language_profile_id: None,
        progress: None,
        created_at: 1,
        updated_at: 1,
        error: None,
        seasons: Vec::new(),
    }
}

/// "Abspielen" on an open page needs the item the request led to: with the state, and only for who may open it.
#[tokio::test]
async fn a_fulfilled_request_names_its_item_to_who_may_open_it() {
    let w = world();
    let (secret, public) = (w.secret_movie, w.movie);
    let (w, _, _, store) = rig_with(w, move |_| Arc::new(Holds(secret, public)));
    // Bob asked himself, but the first film landed in a library that is closed to him.
    let (bob, root) = (w.login("bob").await, w.login("root").await);
    let (closed, runs, here) = (
        film(7, w.bob, 42, RequestState::Available),
        film(8, w.bob, 43, RequestState::Processing),
        film(9, w.bob, 44, RequestState::Available),
    );
    for r in [&closed, &runs, &here] {
        RequestRepo::insert(&store, r).unwrap();
    }
    let addr = w.serve().await;
    for (who, sees_closed) in [(&root, true), (&bob, false)] {
        let mut ws = open(addr, who, json!(["requests"])).await;
        let list = w.send(get("/requests").token(who)).await.json();
        for (r, item) in [
            (&closed, sees_closed.then_some(secret)),
            (&runs, None),
            (&here, Some(public)),
        ] {
            let one = format!("/requests/{}", r.id);
            let one = w.send(get(&one).token(who)).await.json();
            let listed = list["requests"].as_array().unwrap();
            let listed = listed.iter().find(|x| x["id"] == r.id.to_string());
            w.core.hub().emit(Event::RequestChanged { request: r.id });
            let told = request_msg(&mut ws, 5).await.unwrap();
            for v in [&one, listed.unwrap(), &told["request"]] {
                let named = v.get("itemId").and_then(Value::as_str);
                assert_eq!(named, item.map(|i| i.to_string()).as_deref(), "{v}");
                // What the person asked for, never what the library calls it.
                assert_eq!(v["title"], r.title);
                assert_eq!(v["poster"], Value::Null);
                assert_eq!(
                    v.to_string().contains(&secret.to_string()),
                    item == Some(secret)
                );
            }
        }
    }
}

/// The three ways one row is read: alone, in the list and over the socket.
async fn three_ways(w: &World, token: &str, ws: &mut Ws, path: &str, e: Event) -> [Value; 3] {
    let kind = match e {
        Event::MusicRequestChanged { .. } => "music_request",
        _ => "request",
    };
    let one = w.send(get(path).token(token)).await.json();
    let all = path.rsplit_once('/').unwrap().0;
    let list = w.send(get(all).token(token)).await.json();
    let listed = list["requests"].as_array().unwrap();
    let listed = listed.iter().find(|x| x["id"] == one["id"]).cloned();
    w.core.hub().emit(e);
    let told = loop {
        let v = next(ws, 5).await.expect("the socket is told");
        if v["type"] == kind {
            break v["request"].clone();
        }
    };
    [one, listed.expect("in the list"), told]
}

/// `userName` is for who decides on requests, not for who may merely read all of them.
#[tokio::test]
async fn only_who_approves_reads_the_name_behind_a_request() {
    // Bob has a picture.
    let faces = std::env::temp_dir().join(format!("asked-faces-{}", std::process::id()));
    let w = world_avatars(faces.clone());
    engine_auth::avatar::AvatarStore::new(faces.clone())
        .put(w.bob, &[0xff, 0xd8, 0xff, 0xe0])
        .unwrap();
    let (w, svc, _, store) = rig_with(w, |s| Arc::new(s.clone()));
    let (root, alice, bob) = (
        w.login("root").await,
        w.login("alice").await,
        w.login("bob").await,
    );
    // The account of the second one is gone.
    let gone = Id::from_bytes([99; 16]);
    let (bobs, orphan) = (
        film(7, w.bob, 42, RequestState::Pending),
        film(8, gone, 43, RequestState::Pending),
    );
    for r in [&bobs, &orphan] {
        RequestRepo::insert(&store, r).unwrap();
    }
    let addr = w.serve().await;
    let bobs_name = format!("user-{}", w.bob);
    let boss = Actor {
        id: w.root_user,
        admin: true,
    };
    // Alice first only reads everybody's requests (the standard right), then also approves them.
    for (token, approves, manager) in [
        (&root, true, false),
        (&bob, false, false),
        (&alice, false, false),
        (&alice, true, true),
    ] {
        if manager {
            let mut r = RequestRights::default();
            r.grant(RequestPerm::MANAGE_REQUESTS);
            svc.set_rights(&boss, Some(w.alice), &r).unwrap();
        }
        let mut ws = open(addr, token, json!(["requests"])).await;
        let mut read = vec![(&bobs, approves.then_some(&bobs_name))];
        if token != &bob {
            read.push((&orphan, None));
        }
        for (r, name) in read {
            let path = format!("/requests/{}", r.id);
            let e = Event::RequestChanged { request: r.id };
            for v in three_ways(&w, token, &mut ws, &path, e).await {
                assert_eq!(v["id"], r.id.to_string());
                assert_eq!(v.get("userName"), name.map(|n| json!(n)).as_ref(), "{v}");
                assert_eq!(
                    v.get("hasAvatar"),
                    name.map(|_| json!(true)).as_ref(),
                    "{v}"
                );
            }
        }
    }
    // The answer to a decision is the same row.
    let decline = format!("/requests/{}/decline", bobs.id);
    let decline = get(&decline)
        .method(axum::http::Method::POST)
        .token(&alice)
        .json(json!({}));
    let v = w.send(decline).await.json();
    assert_eq!(
        (&v["state"], &v["userName"]),
        (&json!("declined"), &json!(bobs_name))
    );
    std::fs::remove_dir_all(faces).unwrap();
}

#[tokio::test]
async fn only_who_approves_reads_the_name_behind_a_music_request() {
    use engine_domain::music_requests::{MusicRequestKind, MusicRequestPerm, MusicRights};
    use engine_requests::NewMusicRequest;
    let (w, svc, _) = music_rig();
    let (root, alice, bob) = (
        w.login("root").await,
        w.login("alice").await,
        w.login("bob").await,
    );
    let ask = |user: Id, mbid: &str| {
        let who = Actor {
            id: user,
            admin: false,
        };
        let n = NewMusicRequest {
            kind: MusicRequestKind::Album,
            mbid: mbid.into(),
            title: "OK Computer".into(),
            artist: Some("Radiohead".into()),
        };
        svc.create(&who, n).unwrap().id
    };
    let bobs = ask(w.bob, "5b11f4ce-a62d-471e-81fc-a69a8278c7da");
    // The account of the second one is gone.
    let orphan = ask(
        Id::from_bytes([99; 16]),
        "0383dadf-2a4e-4d10-a46a-e9e041da8eb3",
    );
    let addr = w.serve().await;
    let bobs_name = format!("user-{}", w.bob);
    let boss = Actor {
        id: w.root_user,
        admin: true,
    };
    for (token, approves, manager) in [
        (&root, true, false),
        (&bob, false, false),
        (&alice, false, false),
        (&alice, true, true),
    ] {
        if manager {
            let r = MusicRights {
                perm: MusicRequestPerm::MANAGE,
                ..MusicRights::default()
            };
            svc.set_rights(&boss, Some(w.alice), &r).unwrap();
        }
        let mut ws = open(addr, token, json!(["requests"])).await;
        let mut read = vec![(bobs, approves.then_some(&bobs_name))];
        if token != &bob {
            read.push((orphan, None));
        }
        for (id, name) in read {
            let path = format!("/music/requests/{id}");
            let e = Event::MusicRequestChanged { request: id };
            for v in three_ways(&w, token, &mut ws, &path, e).await {
                assert_eq!(v["id"], id.to_string());
                assert_eq!(v.get("userName"), name.map(|n| json!(n)).as_ref(), "{v}");
            }
        }
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open(addr: SocketAddr, token: &str, topics: Value) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
        .await
        .unwrap();
    let hello = json!({"type": "hello", "token": token, "topics": topics});
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    // The welcome is the first thing; after it only what the topics ask for.
    loop {
        let v = next(&mut ws, 5).await.expect("a welcome");
        if v["type"] == "welcome" {
            return ws;
        }
    }
}

async fn next(ws: &mut Ws, secs: u64) -> Option<Value> {
    loop {
        match tokio::time::timeout(Duration::from_secs(secs), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => {
                return Some(serde_json::from_str(t.as_str()).unwrap());
            }
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

/// The next `request` message, if one comes within the time.
async fn request_msg(ws: &mut Ws, secs: u64) -> Option<Value> {
    loop {
        let v = next(ws, secs).await?;
        if v["type"] == "request" {
            return Some(v);
        }
    }
}

#[tokio::test]
async fn a_request_change_reaches_the_owner_and_readers_only() {
    let (w, svc, sink) = rig();
    let (alice, bob, root) = (
        w.login("alice").await,
        w.login("bob").await,
        w.login("root").await,
    );
    let addr = w.serve().await;
    let mut owner = open(addr, &alice, json!(["requests"])).await;
    let mut plain = open(addr, &bob, json!(["requests"])).await;
    let mut admin = open(addr, &root, json!(["requests"])).await;
    assert!(
        svc.watched(),
        "an open socket with the topic is somebody who looks"
    );
    let mut no_topic = open(addr, &alice, json!(["changes"])).await;

    let who = Actor {
        id: w.alice,
        admin: false,
    };
    let r = svc
        .request_title(&who, RequestKind::Movie, 42, None, NewRequest::default())
        .await
        .unwrap();
    let events: Vec<Event> = sink.0.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::RequestChanged { request } if *request == r.id)),
        "{events:?}"
    );
    for e in events {
        w.core.hub().emit(e);
    }

    let m = request_msg(&mut owner, 5).await.expect("owner is told");
    assert_eq!(m["request"]["id"], r.id.to_string());
    assert_eq!(m["request"]["title"], "Title 42");
    assert_eq!(m["request"]["userId"], w.alice.to_string());
    let m = request_msg(&mut admin, 5).await.expect("a reader is told");
    assert_eq!(m["request"]["id"], r.id.to_string());
    // Another plain user and a socket without the topic get nothing.
    assert!(request_msg(&mut plain, 1).await.is_none());
    assert!(request_msg(&mut no_topic, 1).await.is_none());
    // Taken back in one window: the others hear that it is gone, which says nothing about what it was.
    svc.delete(&who, r.id).unwrap();
    w.core.hub().emit(Event::RequestChanged { request: r.id });
    let gone = json!({"type": "request_removed", "id": r.id.to_string()});
    for ws in [&mut owner, &mut admin] {
        let m = loop {
            let m = next(ws, 5).await.expect("they are told");
            if m["type"] != "heartbeat" {
                break m;
            }
        };
        assert_eq!(m, gone);
    }
    // Everybody with the topic has gone: nobody looks any more.
    for mut ws in [owner, plain, admin] {
        ws.close(None).await.unwrap();
    }
    let t0 = std::time::Instant::now();
    while svc.watched() {
        assert!(t0.elapsed() < Duration::from_secs(10), "still watched");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Music requests are on; Bob may request but not read other people's.
fn music_rig() -> (World, engine_requests::MusicRequests, Arc<Sink>) {
    use engine_domain::music_requests::{MusicRequestPerm, MusicRights};
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary};
    use engine_requests::{MusicRequests, MusicRequestsConfig};
    let store = Store::new();
    let sink = Arc::new(Sink::default());
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec!["/media/music".into()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let svc = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    })
    .with_sink(Arc::<Sink>::clone(&sink));
    let mut w = world();
    for u in [w.alice, w.bob, w.root_user] {
        user_row(&store, u);
    }
    let rights = MusicRights {
        perm: MusicRequestPerm::REQUEST,
        ..MusicRights::default()
    };
    let boss = Actor {
        id: w.root_user,
        admin: true,
    };
    svc.set_rights(&boss, Some(w.bob), &rights).unwrap();
    w.app = w.app.clone().layer(axum::Extension(svc.clone()));
    (w, svc, sink)
}

#[tokio::test]
async fn a_music_request_change_reaches_the_owner_and_readers_only() {
    use engine_domain::music_requests::MusicRequestKind;
    use engine_requests::NewMusicRequest;
    let (w, svc, sink) = music_rig();
    let (alice, bob, root) = (
        w.login("alice").await,
        w.login("bob").await,
        w.login("root").await,
    );
    let addr = w.serve().await;
    let mut owner = open(addr, &root, json!(["requests"])).await;
    let mut plain = open(addr, &bob, json!(["requests"])).await;
    let mut no_topic = open(addr, &alice, json!(["changes"])).await;
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    let r = svc
        .create(
            &admin,
            NewMusicRequest {
                kind: MusicRequestKind::Album,
                mbid: "5b11f4ce-a62d-471e-81fc-a69a8278c7da".into(),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
            },
        )
        .unwrap();
    let events: Vec<Event> = sink.0.lock().unwrap().clone();
    assert!(!events.is_empty());
    for e in events {
        w.core.hub().emit(e);
    }
    let m = loop {
        let v = next(&mut owner, 5).await.expect("the owner is told");
        if v["type"] == "music_request" {
            break v;
        }
    };
    assert_eq!(m["request"]["id"], r.id.to_string());
    assert_eq!(m["request"]["area"], "music");
    assert_eq!(m["request"]["title"], "OK Computer");
    for ws in [&mut plain, &mut no_topic] {
        while let Some(v) = next(ws, 1).await {
            assert_ne!(v["type"], "music_request", "{v}");
        }
    }
    // Taken back in one window: the others hear that it is gone.
    sink.0.lock().unwrap().clear();
    svc.delete(&admin, r.id).unwrap();
    let events: Vec<Event> = sink.0.lock().unwrap().clone();
    assert!(!events.is_empty(), "a delete is told");
    for e in events {
        w.core.hub().emit(e);
    }
    let m = loop {
        let v = next(&mut owner, 5).await.expect("the owner is told");
        if v["type"] == "request_removed" {
            break v;
        }
    };
    assert_eq!(
        m,
        json!({"type": "request_removed", "id": r.id.to_string()})
    );
}

/// The `jobs` topic is for administrators; a PIN sign-in is never one (SEC-15).
#[tokio::test]
async fn a_pin_session_of_an_admin_gets_no_job_progress() {
    let w = world();
    let root = w.login("root").await;
    let owner = w.session(&root);
    w.core
        .set_pin(&owner, w.root_user, Some("1234"), Some("secret-pass"))
        .unwrap();
    let pin = w
        .core
        .login(engine_core::LoginRequest {
            username: "root".into(),
            password: Some("1234".to_owned().into()),
            client: engine_auth::ClientAuth {
                client: "Swiftly".into(),
                device: "Phone".into(),
                device_id: "pin-dev".into(),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap();
    assert!(pin.device.pin_login);
    let addr = w.serve().await;
    let mut full = open(addr, &root, json!(["jobs"])).await;
    let mut limited = open(addr, pin.token.expose(), json!(["jobs"])).await;
    w.core.hub().emit(Event::JobProgress {
        job: w.lib_movies,
        kind: engine_domain::JobKind::Scan,
        done: 1,
        total: 2,
    });
    let m = next(&mut full, 5).await.expect("an admin is told");
    assert_eq!(m["type"], "job_progress");
    assert!(next(&mut limited, 1).await.is_none());
}
