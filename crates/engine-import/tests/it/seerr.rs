#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The Seerr import against a fake Seerr: answers shaped like the real API (users with permission
//! bits and quotas, requests with media and seasons, Radarr/Sonarr settings, blocklist, issues).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use engine_db::Store;
use engine_domain::requests::WatchlistRepo;
use engine_domain::requests::{
    ArrRepo, BlocklistRepo, RequestFilter, RequestPerm, RequestRepo, RequestRights, RequestState,
};
use engine_domain::{Id, NewUser, NotifyEvent, NotifyRepo, Policy, SettingRepo, UserRepo};
use engine_import::{SeerrReport, SeerrRequest, run_seerr};
use engine_requests::came_from_seerr;
use engine_requests::crypto::Seal;
use serde_json::{Value, json};

const KEY: &str = "seerr-admin-key-123";
const JF_ALICE: &str = "11111111-1111-1111-1111-111111111111";

struct Fake {
    hits: AtomicU32,
    blacklist_name: bool,
    /// An old Seerr: none of the extra routes (rules, sliders, agents, watchlist) exist.
    old: bool,
    /// Counts more requests than it gives.
    fewer: std::sync::atomic::AtomicBool,
    /// A second Radarr for 4K beside the normal one, and an anime somebody waits for.
    pair: bool,
}

fn page(rows: Value) -> Value {
    let n = rows.as_array().map_or(0, Vec::len);
    json!({"pageInfo": {"pages": 1, "pageSize": 100, "results": n, "page": 1}, "results": rows})
}

fn user(id: i64, name: &str, perm: u32, extra: Value) -> Value {
    let mut u = json!({"id": id, "email": format!("{name}@example.org"), "username": name,
        "displayName": name, "permissions": perm, "userType": 3, "requestCount": 2,
        "createdAt": "2023-01-02T10:00:00.000Z", "updatedAt": "2023-01-02T10:00:00.000Z"});
    u.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    u
}

fn media(kind: &str, tmdb: i64, status: i64) -> Value {
    json!({"id": tmdb, "tmdbId": tmdb, "tvdbId": if kind == "tv" { json!(7000 + tmdb) } else { Value::Null },
        "mediaType": kind, "status": status, "status4k": 1})
}

fn request(
    id: i64,
    kind: &str,
    tmdb: i64,
    status: i64,
    media_status: i64,
    by: i64,
    extra: Value,
) -> Value {
    let mut r = json!({"id": id, "status": status, "type": kind, "is4k": false,
        "media": media(kind, tmdb, media_status), "requestedBy": {"id": by},
        "modifiedBy": if status == 1 { Value::Null } else { json!({"id": 1}) },
        "serverId": 0, "profileId": 4, "rootFolder": "/movies", "languageProfileId": null, "tags": [2],
        "seasons": [], "createdAt": "2024-03-01T08:00:00.000Z", "updatedAt": "2024-03-02T08:00:00.000Z"});
    r.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    r
}

fn extras(path: &str) -> Option<Value> {
    Some(match path {
        // recorded shape of Seerr 3.x: lists as text, one rule per Sonarr server
        "/api/v1/overrideRule" => json!([
            {"id": 1, "users": "2", "genre": "16,18", "language": "ja", "keywords": "", "profileId": 7,
             "rootFolder": "/anime", "tags": "3", "radarrServiceId": null, "sonarrServiceId": 0},
            {"id": 2, "users": "3", "genre": "", "language": "", "keywords": "", "profileId": 8,
             "rootFolder": null, "tags": "", "radarrServiceId": 0, "sonarrServiceId": null},
            {"id": 3, "users": "", "genre": "", "language": "", "keywords": "", "profileId": 9,
             "rootFolder": null, "tags": "", "radarrServiceId": null, "sonarrServiceId": null}
        ]),
        "/api/v1/settings/discover" => json!([
            {"id": 1, "type": 4, "enabled": true, "isBuiltIn": true, "order": 0, "title": "Trending"},
            {"id": 2, "type": 5, "enabled": false, "isBuiltIn": true, "order": 1, "title": "Popular Movies"},
            {"id": 3, "type": 14, "enabled": true, "isBuiltIn": false, "order": 2, "title": "Anime", "data": "16"},
            {"id": 4, "type": 3, "enabled": true, "isBuiltIn": true, "order": 3, "title": "Plex Watchlist"},
            {"id": 5, "type": 6, "enabled": true, "isBuiltIn": true, "order": 4, "title": "Movie Genres"},
            {"id": 6, "type": 99, "enabled": true, "isBuiltIn": false, "order": 5, "title": "Lists"}
        ]),
        "/api/v1/settings/notifications/webhook" => json!({
            "enabled": true, "embedType": 0, "types": 2 | 4,
            "options": {"webhookUrl": "http://127.0.0.1:9/hook/secret-token-xyz", "authHeader": "", "jsonPayload": "e30="}
        }),
        "/api/v1/settings/notifications/discord" => {
            json!({"enabled": true, "types": 2, "options": {"webhookUrl": "https://discord.example/api/webhooks/1/abc"}})
        }
        "/api/v1/settings/notifications/email" => json!({"enabled": false, "options": {}}),
        "/api/v1/user/2/watchlist" => {
            json!({"page": 1, "totalPages": 1, "totalResults": 2, "results": [
                {"ratingKey": "a", "tmdbId": 603, "mediaType": "movie", "title": "The Matrix"},
                {"ratingKey": "b", "tmdbId": 1399, "mediaType": "tv", "title": "Game of Thrones"}
            ]})
        }
        _ => return None,
    })
}

/// What a Seerr with a normal and a 4K Radarr answers differently.
fn pair(path: &str) -> Option<Value> {
    let radarr = |id: i64, uhd: bool, profile: i64, folder: &str| {
        json!({"id": id, "name": format!("Radarr {id}"), "hostname": format!("radarr{id}"), "port": 7878,
            "apiKey": "radarr-secret-key", "useSsl": false, "baseUrl": "", "activeProfileId": profile,
            "activeDirectory": folder, "is4k": uhd, "isDefault": true, "tags": []})
    };
    let rule = |id: i64, server: i64, profile: i64| {
        json!({"id": id, "users": "", "genre": "", "language": "ja", "keywords": "", "profileId": profile,
            "rootFolder": null, "tags": "", "radarrServiceId": server, "sonarrServiceId": null})
    };
    let nothing_chosen =
        json!({"serverId": null, "profileId": null, "rootFolder": null, "tags": null});
    Some(match path {
        "/api/v1/settings/radarr" => {
            json!([
                radarr(0, false, 4, "/movies"),
                radarr(1, true, 5, "/movies4k")
            ])
        }
        "/api/v1/settings/sonarr" => {
            json!([{"id": 0, "name": "Sonarr", "hostname": "sonarr", "port": 8989, "apiKey": "sonarr-secret-key",
                "useSsl": false, "baseUrl": "", "activeProfileId": 6, "activeDirectory": "/tv", "is4k": false,
                "isDefault": true, "seriesType": "standard", "animeSeriesType": "standard", "tags": []}])
        }
        // the 4K rule comes first: it must not win for a plain request
        "/api/v1/overrideRule" => {
            let mut shows = rule(3, 0, 6);
            shows["radarrServiceId"] = Value::Null;
            shows["sonarrServiceId"] = json!(0);
            json!([rule(1, 1, 8), rule(2, 0, 7), shows])
        }
        "/api/v1/request" => {
            let mut anime = request(20, "tv", 1429, 1, 1, 2, nothing_chosen);
            anime["seasons"] = json!([{"seasonNumber": 2, "status": 1}]);
            page(json!([anime, request(21, "tv", 1399, 1, 1, 2, json!({}))]))
        }
        "/api/v1/tv/1429" => {
            json!({"name": "Attack on Titan", "firstAirDate": "2013-04-07",
                "keywords": [{"id": 210_024, "name": "anime"}],
                "seasons": [{"seasonNumber": 2, "episodeCount": 12}]})
        }
        _ => return None,
    })
}

fn body(path: &str, blacklist_name: bool, old: bool) -> Option<Value> {
    if !old && let Some(v) = extras(path) {
        return Some(v);
    }
    Some(match path {
        "/api/v1/status" => json!({"version": "2.7.3"}),
        "/api/v1/user" => page(json!([
            user(
                1,
                "alice",
                2,
                json!({"jellyfinUserId": JF_ALICE.replace('-', ""), "username": "alice-old"})
            ),
            user(
                2,
                "Bob",
                32 | 262_144 | 128,
                json!({"movieQuotaLimit": 3, "movieQuotaDays": 14, "tvQuotaLimit": 6})
            ),
            user(3, "stranger", 32, json!({})),
        ])),
        "/api/v1/settings/main" => {
            json!({"defaultPermissions": 32 | 128 | 1024, "partialRequestsEnabled": true,
            "defaultQuotas": {"movie": {"quotaLimit": 5, "quotaDays": 7}, "tv": {"quotaLimit": 0, "quotaDays": 7}}})
        }
        "/api/v1/settings/radarr" => {
            json!([{"id": 0, "name": "Radarr", "hostname": "radarr", "port": 7878, "apiKey": "radarr-secret-key",
            "useSsl": false, "baseUrl": "", "activeProfileId": 4, "activeProfileName": "HD", "activeDirectory": "/movies",
            "is4k": false, "minimumAvailability": "released", "tags": [2], "isDefault": true}])
        }
        "/api/v1/settings/sonarr" => {
            json!([{"id": 0, "name": "Sonarr", "hostname": "sonarr", "port": 8989, "apiKey": "sonarr-secret-key",
            "useSsl": true, "baseUrl": "/tv", "activeProfileId": 6, "activeDirectory": "/tv", "is4k": false, "isDefault": true,
            "seriesType": "standard", "animeSeriesType": "anime", "activeAnimeProfileId": 9, "activeAnimeDirectory": "/anime",
            "animeTags": [3], "activeLanguageProfileId": 1, "enableSeasonFolders": false, "monitorNewItems": "none", "tagRequests": true, "tags": []},
            {"id": 1, "name": "Broken", "hostname": "x", "port": 1, "apiKey": "", "useSsl": false, "is4k": true, "isDefault": false}])
        }
        "/api/v1/request" => page(json!([
            request(10, "movie", 603, 1, 1, 2, json!({})),
            request(11, "movie", 604, 2, 3, 2, json!({"serverId": 0})),
            request(12, "movie", 605, 3, 1, 1, json!({})),
            request(
                13,
                "tv",
                1399,
                2,
                4,
                1,
                json!({"serverId": 0, "seasons": [{"seasonNumber": 1, "status": 5}, {"seasonNumber": 2, "status": 2}]})
            ),
            request(14, "movie", 606, 1, 1, 3, json!({})),
            request(15, "movie", 603, 1, 1, 1, json!({})),
        ])),
        "/api/v1/blocklist" if !blacklist_name => page(
            json!([{"id": 1, "mediaType": "movie", "tmdbId": 999, "title": "Nope", "user": {"id": 2}, "blocklistedTags": null, "createdAt": "2024-01-01T00:00:00.000Z"}]),
        ),
        "/api/v1/blacklist" if blacklist_name => page(
            json!([{"id": 1, "mediaType": "movie", "tmdbId": 999, "title": "Nope", "user": {"id": 2}, "createdAt": "2024-01-01T00:00:00.000Z"}]),
        ),
        "/api/v1/issue" => page(
            json!([{"id": 5, "issueType": 3, "status": 2, "problemSeason": 1, "problemEpisode": 2,
            "media": {"tmdbId": 1399, "mediaType": "tv"}, "createdBy": {"id": 2}, "modifiedBy": {"id": 1},
            "comments": [{"id": 1, "message": "no subtitles", "user": {"id": 2}, "createdAt": "2024-04-01T10:00:00.000Z", "updatedAt": "2024-04-01T10:00:00.000Z"},
                         {"id": 2, "message": "fixed", "user": {"id": 1}, "createdAt": "2024-04-02T10:00:00.000Z", "updatedAt": "2024-04-02T10:00:00.000Z"},
                         {"id": 3, "message": "who?", "user": {"id": 3}, "createdAt": "2024-04-03T10:00:00.000Z", "updatedAt": "2024-04-03T10:00:00.000Z"}],
            "createdAt": "2024-04-01T10:00:00.000Z", "updatedAt": "2024-04-02T10:00:00.000Z"}]),
        ),
        "/api/v1/movie/603" => {
            json!({"title": "The Matrix", "releaseDate": "1999-03-30", "posterPath": "/m.jpg"})
        }
        "/api/v1/movie/604" => json!({"title": "Reloaded", "releaseDate": "2003-05-15"}),
        "/api/v1/tv/1399" => {
            json!({"name": "Game of Thrones", "firstAirDate": "2011-04-17", "posterPath": "/g.jpg",
                "inProduction": true, "lastEpisodeToAir": {"seasonNumber": 2, "episodeNumber": 4},
                "seasons": [{"seasonNumber": 1, "episodeCount": 10}, {"seasonNumber": 2, "episodeCount": 8}]})
        }
        _ => return None,
    })
}

async fn handle(State(f): State<Arc<Fake>>, h: HeaderMap, uri: Uri) -> Response {
    f.hits.fetch_add(1, Ordering::SeqCst);
    if uri.path() != "/api/v1/status"
        && h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(KEY)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let own = f.pair.then(|| pair(uri.path())).flatten();
    match own.or_else(|| body(uri.path(), f.blacklist_name, f.old)) {
        Some(mut v) => {
            if f.fewer.load(Ordering::SeqCst) && uri.path() == "/api/v1/request" {
                let first = uri.query().is_some_and(|q| q.contains("skip=0"));
                let rows = v["results"].as_array().map_or(0, Vec::len);
                v["pageInfo"]["results"] = json!(rows + 5);
                if !first {
                    v["results"] = json!([]);
                }
            }
            axum::Json(v).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn start(blacklist_name: bool) -> (String, Arc<Fake>) {
    start_with(blacklist_name, false)
}

fn start_with(blacklist_name: bool, old: bool) -> (String, Arc<Fake>) {
    serve(Fake {
        hits: AtomicU32::new(0),
        blacklist_name,
        old,
        fewer: Default::default(),
        pair: false,
    })
}

fn start_pair() -> (String, Arc<Fake>) {
    serve(Fake {
        hits: AtomicU32::new(0),
        blacklist_name: false,
        old: false,
        fewer: Default::default(),
        pair: true,
    })
}

fn serve(fake: Fake) -> (String, Arc<Fake>) {
    let fake = Arc::new(fake);
    let state = Arc::clone(&fake);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            axum::serve(l, Router::new().fallback(handle).with_state(state))
                .await
                .unwrap();
        });
    });
    (format!("http://127.0.0.1:{}", rx.recv().unwrap()), fake)
}

fn engine() -> (Store, Id, Id) {
    let s = Store::new();
    let mk = |name: &str, admin: bool| {
        let policy = Policy {
            is_administrator: admin,
            ..Policy::default()
        };
        UserRepo::create(
            &s,
            NewUser {
                name: name.into(),
                password_hash: None,
                policy,
                now: 1,
            },
        )
        .unwrap()
        .id
    };
    let alice = mk("alice-engine", true);
    let bob = mk("bob", false);
    UserRepo::add_alias(&s, alice, JF_ALICE.parse().unwrap(), "jellyfin", 1).unwrap();
    (s, alice, bob)
}

fn go(s: &Store, url: &str, key: &str, dry: bool) -> engine_domain::Result<SeerrReport> {
    run_seerr(
        s,
        &SeerrRequest {
            url: url.into(),
            key: key.into(),
            dry_run: dry,
        },
        &Seal::new(b"master"),
    )
}

fn rights(s: &Store, u: Id) -> Option<RequestRights> {
    SettingRepo::get(s, &format!("requests.rights.{u}"))
        .unwrap()
        .map(|v| serde_json::from_value(v).unwrap())
}

#[test]
fn dry_run_counts_and_writes_nothing() {
    let (url, _f) = start(false);
    let (s, _, bob) = engine();
    let r = go(&s, &url, KEY, true).unwrap();
    assert!(r.dry_run);
    assert_eq!(
        (
            r.users.total,
            r.users.matched,
            r.users.by_id,
            r.users.by_name
        ),
        (3, 2, 1, 1)
    );
    assert_eq!(r.users.unmatched.len(), 1);
    assert_eq!(r.users.unmatched[0].name, "stranger");
    assert_eq!(
        (r.users.unmatched[0].requests, r.users.unmatched[0].issues),
        (1, 0)
    );
    assert_eq!(r.requests.created, 4);
    assert_eq!(r.requests.skipped_no_user, 1);
    assert_eq!(r.requests.skipped_duplicate, 1);
    assert_eq!((r.servers.created, r.servers.skipped), (1 + 1, 1));
    assert!(
        r.problems
            .iter()
            .any(|p| p.code == "server_no_key" && p.subject == "Broken")
    );
    assert!(rights(&s, bob).is_none());
    assert!(ArrRepo::list(&s).unwrap().is_empty());
    assert!(BlocklistRepo::list(&s).unwrap().is_empty());
}

#[test]
fn apply_maps_every_kind_and_is_idempotent() {
    let (url, _f) = start(false);
    let (s, alice, bob) = engine();
    let r = go(&s, &url, KEY, false).unwrap();
    assert!(!r.dry_run);
    // rights: Bob's bits and his own quota; Alice (Seerr admin bit) matched through the Jellyfin id.
    let b = rights(&s, bob).unwrap();
    assert_eq!(b.perm.bits(), 32 | 262_144 | 128);
    assert!(b.perm.contains(RequestPerm::AUTO_APPROVE));
    assert_eq!(
        (
            b.quota_movies,
            b.quota_seasons,
            b.quota_days,
            b.quota_inherit
        ),
        (Some(3), Some(6), 14, false)
    );
    assert!(rights(&s, alice).unwrap().perm.contains(RequestPerm::ADMIN));
    // server defaults
    let d: RequestRights = serde_json::from_value(
        SettingRepo::get(&s, "requests.rights.default")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(d.perm.bits(), 32 | 128 | 1024);
    let q = SettingRepo::get(&s, "requests.quota.default")
        .unwrap()
        .unwrap();
    assert_eq!(q["movies"], 5);
    assert!(q["seasons"].is_null());
    // Arr servers: key sealed, extras mapped, url from host/port/base
    let arr = ArrRepo::list(&s).unwrap();
    assert_eq!(arr.len(), 2);
    let sonarr = arr
        .iter()
        .find(|a| a.kind == engine_domain::requests::ArrKind::Sonarr)
        .unwrap();
    assert_eq!(sonarr.url, "https://sonarr:8989/tv");
    assert!(sonarr.is_default);
    assert_eq!(sonarr.extras.anime_profile_id, Some(9));
    assert_eq!(sonarr.extras.anime_root_folder.as_deref(), Some("/anime"));
    assert_eq!(sonarr.extras.anime_tags, vec![3]);
    assert!(!sonarr.extras.monitor_new_seasons && !sonarr.extras.season_folder);
    assert!(sonarr.extras.tag_requests, "Seerr's tagRequests moves over");
    let seal = Seal::new(b"master");
    assert_eq!(
        seal.open(
            sonarr.api_key_enc.as_ref().unwrap(),
            sonarr.id.to_string().as_bytes()
        )
        .as_deref(),
        Some("sonarr-secret-key")
    );
    // blocklist
    let bl = BlocklistRepo::list(&s).unwrap();
    assert_eq!(
        (bl.len(), bl[0].tmdb_id, bl[0].created_by),
        (1, Some(999), bob)
    );
    // requests
    let all = engine_domain::requests::RequestRepo::list(
        &s,
        &engine_domain::requests::RequestFilter::default(),
    )
    .unwrap();
    assert_eq!(all.len(), 4);
    let by_tmdb = |t: i64| all.iter().find(|r| r.tmdb_id == Some(t)).unwrap();
    let m = by_tmdb(603);
    assert_eq!(
        (
            m.state,
            m.title.as_str(),
            m.year,
            m.poster.as_deref(),
            m.user_id,
            m.profile_id,
            m.tags.clone()
        ),
        (
            RequestState::Pending,
            "The Matrix",
            Some(1999),
            Some("/m.jpg"),
            bob,
            Some(4),
            vec![2]
        )
    );
    assert_eq!(by_tmdb(604).state, RequestState::Processing);
    assert_eq!(by_tmdb(604).approved_by, Some(alice));
    assert!(by_tmdb(604).arr_service_id.is_some());
    assert_eq!(by_tmdb(605).state, RequestState::Declined);
    let tv = by_tmdb(1399);
    assert_eq!(tv.state, RequestState::PartiallyAvailable);
    assert_eq!(
        tv.seasons
            .iter()
            .map(|x| (x.season, x.state, x.episodes))
            .collect::<Vec<_>>(),
        vec![
            (1, RequestState::Available, 10),
            // Without the number the first episode would read as the whole season.
            (2, RequestState::PartiallyAvailable, 4)
        ]
    );
    // no user was invented
    assert_eq!(UserRepo::list(&s).unwrap().len(), 2);
    // issues: stranger's comment skipped, status and numbers kept
    assert_eq!(
        (
            r.issues.issues.created,
            r.issues.comments,
            r.issues.comments_skipped
        ),
        (1, 2, 1)
    );
    // second run changes nothing
    let r2 = go(&s, &url, KEY, false).unwrap();
    assert_eq!(
        (
            r2.requests.created,
            r2.servers.created,
            r2.blocklist.created,
            r2.issues.issues.created,
            r2.users.rights_set
        ),
        (0, 0, 0, 0, 0)
    );
    assert_eq!(
        (
            r2.requests.unchanged,
            r2.servers.unchanged,
            r2.blocklist.unchanged,
            r2.issues.issues.unchanged
        ),
        (4, 2, 1, 1)
    );
    assert!(!r2.defaults.rights_set && !r2.defaults.quota_set);
    assert_eq!(ArrRepo::list(&s).unwrap().len(), 2);
}

#[test]
fn old_seerr_calls_the_blocklist_blacklist() {
    let (url, _f) = start(true);
    let (s, ..) = engine();
    let r = go(&s, &url, KEY, false).unwrap();
    assert_eq!(r.blocklist.created, 1);
}

#[test]
fn an_address_without_a_seerr_is_an_error_not_an_empty_move() {
    let (url, _f) = start(false);
    let (s, ..) = engine();
    assert!(go(&s, &format!("{url}/elsewhere"), KEY, true).is_err());
}

#[test]
fn a_refused_key_is_an_error_without_the_key_in_it() {
    let (url, _f) = start(false);
    let (s, ..) = engine();
    let e = go(&s, &url, "wrong-key-value", true)
        .unwrap_err()
        .to_string();
    assert!(e.contains("API key"), "{e}");
    assert!(!e.contains("wrong-key-value"));
}

#[test]
fn a_title_seerr_cannot_name_comes_from_the_engines_own_library() {
    use engine_domain::{
        ItemKind, ItemRepo, Library, LibraryKind, LibraryRepo, NewLibrary, Provider,
    };
    let (url, _f) = start(false);
    let (s, _alice, _bob) = engine();
    let lib: Library = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Mixed,
            roots: vec![std::path::PathBuf::from("/data/Movies")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mut local = crate::common::up(
        &lib,
        ItemKind::Movie,
        "Local Title",
        Some(2005),
        "tmdb:movie:605",
        None,
    );
    local.provider_ids = vec![(Provider::Tmdb, "605".into())];
    ItemRepo::upsert_batch(&s, vec![local]).unwrap();

    let r = go(&s, &url, KEY, false).unwrap();
    let all = engine_domain::requests::RequestRepo::list(
        &s,
        &engine_domain::requests::RequestFilter::default(),
    )
    .unwrap();
    let by_tmdb = |t: i64| all.iter().find(|r| r.tmdb_id == Some(t)).unwrap();
    // 605: Seerr has no title, the library does. 1399 and 603 keep Seerr's.
    assert_eq!(
        (by_tmdb(605).title.as_str(), by_tmdb(605).year),
        ("Local Title", Some(2005))
    );
    assert_eq!(by_tmdb(603).title, "The Matrix");
    // Nothing was left to guess for the request; the report no longer counts it as unknown.
    assert!(r.problems.iter().all(|p| p.code != "title_unknown"));
}

#[test]
fn a_title_nobody_knows_stays_tmdb_number() {
    let (url, _f) = start(false);
    let (s, _a, _b) = engine();
    go(&s, &url, KEY, false).unwrap();
    let all = engine_domain::requests::RequestRepo::list(
        &s,
        &engine_domain::requests::RequestFilter::default(),
    )
    .unwrap();
    assert_eq!(
        all.iter().find(|r| r.tmdb_id == Some(605)).unwrap().title,
        "TMDB 605"
    );
}

fn has(r: &SeerrReport, code: &str, subject: &str) -> bool {
    r.problems
        .iter()
        .any(|p| p.code == code && p.subject == subject)
}

#[test]
fn overrides_sliders_watchlist_and_webhook_move_and_a_second_run_changes_nothing() {
    let (url, _f) = start(false);
    let (s, _, bob) = engine();
    let dry = go(&s, &url, KEY, true).unwrap();
    assert_eq!((dry.overrides.created, dry.watchlist.created), (1, 2));
    assert!(
        SettingRepo::get(&s, "requests.overrides")
            .unwrap()
            .is_none()
    );
    assert!(NotifyRepo::list(&s).unwrap().is_empty());

    let r = go(&s, &url, KEY, false).unwrap();
    // override rules: #1 moves (Bob matched, Sonarr -> shows); #2 names a user that is not here, #3 has no condition
    assert_eq!(
        (r.overrides.total, r.overrides.created, r.overrides.skipped),
        (3, 1, 2)
    );
    assert!(has(&r, "override_no_user", "#2"));
    assert!(has(&r, "override_invalid", "#3"));
    let rules: Vec<engine_requests::OverrideRule> =
        serde_json::from_value(SettingRepo::get(&s, "requests.overrides").unwrap().unwrap())
            .unwrap();
    assert_eq!(rules.len(), 1);
    let rule = &rules[0];
    assert_eq!(rule.id, "seerr-1");
    assert_eq!(rule.users, vec![bob.to_string()]);
    assert_eq!(rule.kind, Some(engine_domain::requests::RequestKind::Tv));
    assert_eq!(
        (rule.genres.clone(), rule.languages.clone(), rule.profile_id),
        (vec![16, 18], vec!["ja".to_owned()], Some(7))
    );
    assert_eq!(
        (rule.root_folder.as_deref(), rule.tags.clone()),
        (Some("/anime"), vec![3])
    );
    // sliders: three rows moved in Seerr's order; the watchlist and genre-browse rows of Seerr itself have
    // no twin and every Seerr has them, so they are skipped without a problem; a row an admin added
    // and that cannot move is named
    assert_eq!(
        (r.sliders.total, r.sliders.created, r.sliders.skipped),
        (6, 3, 3)
    );
    assert!(!has(&r, "slider_unsupported", "Plex Watchlist"));
    assert!(!has(&r, "slider_unsupported", "Movie Genres"));
    assert!(has(&r, "slider_unsupported", "Lists"));
    let sl = SettingRepo::get(&s, "discover.sliders").unwrap().unwrap();
    let ids: Vec<String> = sl
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        ids,
        ["trending", "popular", "genre", "newAlbums", "topArtists"]
    );
    assert_eq!(sl[1]["enabled"], false);
    assert_eq!(
        (sl[2]["title"].as_str(), sl[2]["data"].as_str()),
        (Some("Anime"), Some("16"))
    );
    // watchlist of the matched user
    assert_eq!((r.watchlist.created, r.watchlist.total), (2, 2));
    assert_eq!(WatchlistRepo::list(&s, bob).unwrap().len(), 2);
    // webhook: switched off, address sealed, events from the mask; no key or address in the report
    let t = NotifyRepo::list(&s).unwrap();
    assert_eq!(t.len(), 1);
    assert!(!t[0].enabled);
    let mut ev = t[0].events.clone();
    ev.sort();
    assert_eq!(ev.len(), 2);
    assert!(
        ev.contains(&NotifyEvent::RequestApproved) && ev.contains(&NotifyEvent::RequestPending)
    );
    assert!(!t[0].url_hint.contains("secret-token"));
    assert_eq!(
        Seal::new(b"master")
            .open(&t[0].url_sealed, t[0].id.as_bytes())
            .as_deref(),
        Some("http://127.0.0.1:9/hook/secret-token-xyz")
    );
    assert_eq!(r.notifications.created, 1);
    assert!(has(&r, "notify_agent_unsupported", "discord"));
    assert!(!r.problems.iter().any(|p| p.subject == "email"));
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("secret-token") && !text.contains("discord.example"));

    // second run: nothing new is written
    let again = go(&s, &url, KEY, false).unwrap();
    assert_eq!(again.overrides.created, 0);
    assert_eq!(again.overrides.unchanged, 1);
    assert_eq!((again.sliders.created, again.sliders.unchanged), (0, 6));
    assert_eq!((again.watchlist.created, again.watchlist.unchanged), (0, 2));
    assert_eq!(
        (again.notifications.created, again.notifications.unchanged),
        (0, 1)
    );
    assert_eq!(NotifyRepo::list(&s).unwrap().len(), 1);
    assert_eq!(WatchlistRepo::list(&s, bob).unwrap().len(), 2);
}

#[test]
fn an_admins_own_rows_and_rules_are_kept() {
    let (url, _f) = start(false);
    let (s, _, _) = engine();
    let own = json!([{"kind": "trending", "enabled": true}]);
    SettingRepo::set(&s, "discover.sliders", own.clone(), 1).unwrap();
    let r = go(&s, &url, KEY, false).unwrap();
    assert_eq!((r.sliders.created, r.sliders.unchanged), (0, 6));
    assert_eq!(
        SettingRepo::get(&s, "discover.sliders").unwrap().unwrap(),
        own
    );
}

#[test]
fn an_old_seerr_without_the_extra_routes_names_them_and_still_imports() {
    let (url, _f) = start_with(false, true);
    let (s, _, _) = engine();
    let r = go(&s, &url, KEY, false).unwrap();
    assert!(r.requests.created > 0);
    for part in [
        "overrideRule",
        "settings/discover",
        "settings/notifications/webhook",
        "watchlist",
    ] {
        assert!(has(&r, "not_available", part), "{part}");
    }
    assert!(
        SettingRepo::get(&s, "requests.overrides")
            .unwrap()
            .is_none()
    );
    assert!(SettingRepo::get(&s, "discover.sliders").unwrap().is_none());
    assert!(NotifyRepo::list(&s).unwrap().is_empty());
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

fn requests(s: &Store) -> engine_requests::Requests {
    use engine_requests::{HttpConnector, Requests, RequestsConfig};
    Requests::new(RequestsConfig {
        repo: Arc::new(s.clone()),
        arr: Arc::new(s.clone()),
        avail: Arc::new(s.clone()),
        settings: Arc::new(s.clone()),
        users: Arc::new(s.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"master"),
        connector: Arc::new(HttpConnector),
        discover: None,
    })
}

/// The start page of a person never calls a title new that a request from Seerr stands for.
#[test]
fn a_request_from_seerr_is_told_from_one_made_here() {
    let (url, _f) = start(false);
    let (s, _, _) = engine();
    go(&s, &url, KEY, false).unwrap();
    let moved = RequestRepo::list(&s, &RequestFilter::default()).unwrap();
    assert_eq!(moved.len(), 4);
    assert!(moved.iter().all(|r| came_from_seerr(r.id)));
    assert!(!came_from_seerr(Id::from_bytes([7; 16])));
}

/// "Approve automatically" of Seerr comes along both ways: its default for new users holds for
/// everybody who joins here later, its right per person stays with that person.
#[test]
fn after_the_move_new_people_are_approved_as_seerr_did_it() {
    use engine_requests::{Actor, NewRequest};
    let (url, _f) = start(false);
    let (s, _, bob) = engine();
    let person = |name: &str| {
        let new = NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        };
        UserRepo::create(&s, new).unwrap().id
    };
    // Has rights of her own from before the move, without the automatic approval.
    let carla = person("carla");
    let by_hand = json!({"perm": 32, "quotaInherit": true});
    SettingRepo::set(&s, &format!("requests.rights.{carla}"), by_hand, 1).unwrap();
    go(&s, &url, KEY, false).unwrap();
    let invited = person("invited later");
    let svc = requests(&s);
    let ask = |id, tmdb_id| {
        let film = NewRequest {
            kind: Some(engine_domain::requests::RequestKind::Movie),
            tmdb_id,
            title: "Film".into(),
            ..NewRequest::default()
        };
        svc.create(&Actor { id, admin: false }, film).unwrap().state
    };
    assert_eq!(ask(invited, 9001), RequestState::Approved);
    assert_eq!(ask(bob, 9002), RequestState::Approved);
    assert_eq!(ask(carla, 9003), RequestState::Pending);
}

// Seerr said four episodes of season 2 are out. The library decides from here on.
#[test]
fn after_the_move_one_episode_is_not_the_whole_season() {
    use engine_domain::requests::{RequestFilter, RequestRepo};
    use engine_domain::{
        ItemKind, ItemRepo, LibraryKind, LibraryRepo, NewLibrary, Numbers, ParentRef, Provider,
    };
    let (url, _f) = start(false);
    let (s, ..) = engine();
    go(&s, &url, KEY, false).unwrap();
    let lib = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            roots: vec![std::path::PathBuf::from("/data/Shows")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let numbers = |episode| {
        Some(Numbers {
            season: Some(2),
            episode,
            ..Numbers::default()
        })
    };
    let up = |kind, title: &str, parent| {
        crate::common::up(&lib, kind, title, None, &format!("tv:{title}"), parent)
    };
    let mut show = up(ItemKind::Series, "Show", None);
    show.provider_ids = vec![(Provider::Tmdb, "1399".into())];
    let mut season = up(ItemKind::Season, "Season 2", Some(ParentRef::InBatch(0)));
    season.numbers = numbers(None);
    let season = ItemRepo::upsert_batch(&s, vec![show, season]).unwrap()[1];
    let add = |n: u32| {
        let parent = Some(ParentRef::Existing(season));
        let mut e = up(ItemKind::Episode, &format!("Episode {n}"), parent);
        e.numbers = numbers(Some(n));
        e.files = vec![crate::common::file(
            &lib,
            "Show",
            &format!("S02E0{n}.mkv"),
            1,
        )];
        ItemRepo::upsert_batch(&s, vec![e]).unwrap();
    };
    let svc = requests(&s);
    let season_2 = || {
        svc.evaluate_open().unwrap();
        let all = RequestRepo::list(&s, &RequestFilter::default()).unwrap();
        let show = all.iter().find(|r| r.tmdb_id == Some(1399)).unwrap();
        let of = show.seasons.iter().find(|x| x.season == 2).unwrap();
        of.state
    };
    add(1);
    assert_eq!(season_2(), RequestState::PartiallyAvailable);
    for n in 2..=4 {
        add(n);
    }
    assert_eq!(season_2(), RequestState::Available);
}

/// A list that ends before the number Seerr gave: what is there comes over, and the report says so.
#[test]
fn a_list_that_ends_early_is_named() {
    let (url, f) = start(false);
    let (s, _a, _b) = engine();
    let whole = go(&s, &url, KEY, true).unwrap();
    assert!(!has(&whole, "incomplete", "request"));
    f.fewer.store(true, Ordering::SeqCst);
    let r = go(&s, &url, KEY, true).unwrap();
    assert_eq!(r.requests.created, whole.requests.created);
    assert!(has(&r, "incomplete", "request"), "{:?}", r.problems);
}

// Seerr looks at TMDB's keywords when it sends a request; one that still waits must stay an anime here.
#[test]
fn a_moved_request_for_an_anime_keeps_its_series_type() {
    use engine_domain::requests::{RequestFilter, RequestRepo};
    let (url, _f) = start_pair();
    let (s, ..) = engine();
    go(&s, &url, KEY, false).unwrap();
    let all = RequestRepo::list(&s, &RequestFilter::default()).unwrap();
    let kind = |tmdb| {
        let r = all.iter().find(|r| r.tmdb_id == Some(tmdb)).unwrap();
        (r.state, r.series_type.as_deref())
    };
    assert_eq!(kind(1429), (RequestState::Pending, Some("anime")));
    assert_eq!(kind(1399), (RequestState::Pending, None));
}

// An older engine refuses the whole list when a rule has a field it does not know.
#[test]
fn a_moved_rule_names_the_version_only_where_there_are_two() {
    let (url, _f) = start_pair();
    let (s, ..) = engine();
    go(&s, &url, KEY, false).unwrap();
    let rules = SettingRepo::get(&s, "requests.overrides").unwrap().unwrap();
    let is_4k = |id: &str| {
        let all = rules.as_array().unwrap();
        all.iter().find(|r| r["id"] == id).unwrap().get("is4k")
    };
    assert_eq!(is_4k("seerr-1"), Some(&json!(true)));
    assert_eq!(is_4k("seerr-2"), Some(&json!(false)));
    assert_eq!(is_4k("seerr-3"), None, "one Sonarr only");
}

#[test]
fn the_series_type_for_anime_moves_with_its_sonarr() {
    let (url, _f) = start_pair();
    let (s, ..) = engine();
    go(&s, &url, KEY, false).unwrap();
    let all = ArrRepo::list(&s).unwrap();
    let sonarr = all.iter().find(|a| a.kind.as_str() == "sonarr").unwrap();
    let extras = serde_json::to_value(&sonarr.extras).unwrap();
    assert_eq!(extras["animeSeriesType"], "standard");
}

// In Seerr a rule belongs to one connection. Profile 8 is a number of the 4K Radarr only.
#[test]
fn a_moved_rule_of_the_4k_radarr_stays_with_4k() {
    use engine_requests::{Actor, NewRequest};
    let (url, _f) = start_pair();
    let (s, alice, _) = engine();
    assert_eq!(go(&s, &url, KEY, false).unwrap().overrides.created, 3);
    let svc = requests(&s);
    let me = Actor {
        id: alice,
        admin: true,
    };
    let profile = |is_4k| {
        let mut n = NewRequest {
            kind: Some(engine_domain::requests::RequestKind::Movie),
            tmdb_id: 129,
            is_4k,
            title: "Spirited Away".into(),
            ..NewRequest::default()
        };
        n.facts.language = Some("ja".into());
        svc.create(&me, n).unwrap().profile_id
    };
    assert_eq!((profile(false), profile(true)), (Some(7), Some(8)));
}
