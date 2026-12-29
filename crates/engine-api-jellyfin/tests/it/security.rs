//! IDOR, auth variants, rate limits, Quick Connect, stream path safety (SECURITY.md 2.2-2.5, 2.13, 2.19).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::json;

fn anon(uri: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri)
    }
}

#[tokio::test]
async fn idor_user_without_library_sees_nothing_of_it() {
    let w = world();
    let t = w.login("bob").await;
    let sid = w.secret_movie;
    // every item route answers 404 for an item of a hidden library
    for uri in [
        format!("/Items/{sid}"),
        format!("/Users/{}/Items/{sid}", w.bob),
        format!("/Items/{sid}/PlaybackInfo"),
        format!("/Videos/{sid}/stream?static=true"),
        format!("/Items/{sid}/Download"),
        format!("/Items/{sid}/Download?api_key={t}"),
        format!("/Items/{sid}/Similar"),
        format!("/Shows/{}/Seasons", w.series),
        format!("/Shows/{}/Episodes", w.series),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(
            (r.status, r.body.len()),
            (StatusCode::NOT_FOUND, 0),
            "{uri}"
        );
    }
    let r = w
        .send(
            get(&format!("/Items/{sid}/PlaybackInfo"))
                .method(Method::POST)
                .token(&t)
                .json(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // lists never contain it, also not by explicit ParentId, Ids or recursive search
    for uri in [
        format!("/Items?ParentId={}", w.lib_private),
        format!("/Items?Ids={sid}"),
        "/Items?Recursive=true&SearchTerm=Secret".to_owned(),
        "/Items?Recursive=true".to_owned(),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        let names: Vec<String> = r.json()["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Name"].as_str().unwrap().to_owned())
            .collect();
        assert!(!names.contains(&"Secret".to_owned()), "{uri}: {names:?}");
        assert!(!names.contains(&"Show".to_owned()), "{uri}: {names:?}");
    }
    let views = w.send(get("/UserViews").token(&t)).await.json();
    assert_eq!(views["Items"].as_array().unwrap().len(), 1);
    // progress for an invisible item is refused
    let r = w
        .send(
            get("/Sessions/Playing/Progress")
                .method(Method::POST)
                .token(&t)
                .json(json!({"ItemId": sid.to_string(), "PositionTicks": 5})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // another user's id in the path or query: 403 for a non-admin (SEC-52)
    let r = w
        .send(get(&format!("/Users/{}/Items", w.alice)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&format!("/Items?userId={}", w.alice)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get(&format!("/Users/{}", w.alice)).token(&t))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn parental_rating_hides_items() {
    let w = world();
    UserRepo::set_policy(
        &w.repos,
        w.bob,
        Policy {
            enable_all_folders: true,
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
    )
    .unwrap();
    let t = w.login("bob").await;
    // the fake movie has no rating: unknown rating is hidden with a limit
    let r = w.send(get(&format!("/Items/{}", w.movie)).token(&t)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn token_sources_and_failures() {
    let w = world();
    let t = w.login("alice").await;
    let uri = "/UserViews";
    // Authorization header token, X-Emby-Authorization, X-Emby-Token, api_key and ApiKey query
    let with_token =
        format!(r#"MediaBrowser Client="C", Device="D", DeviceId="i", Version="1", Token="{t}""#);
    assert_eq!(
        w.send(Req {
            headers: vec![("authorization", with_token.clone())],
            ..get(uri)
        })
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        w.send(Req {
            headers: vec![("x-emby-authorization", with_token)],
            ..get(uri)
        })
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        w.send(anon(uri).header("x-emby-token", &t)).await.status,
        StatusCode::OK
    );
    // bad / missing tokens: 401 with empty body
    for r in [
        w.send(anon(uri)).await,
        w.send(anon(uri).header("x-emby-token", "nope")).await,
        w.send(anon(&format!("{uri}?api_key={}", "0".repeat(64))))
            .await,
    ] {
        assert_eq!((r.status, r.body.len()), (StatusCode::UNAUTHORIZED, 0));
    }
    // wrong password: 401 empty; unknown user: the same
    for (u, p) in [("alice", "wrong"), ("nobody", "secret-pass")] {
        let r = w
            .send(
                get("/Users/AuthenticateByName")
                    .method(Method::POST)
                    .json(json!({"Username": u, "Pw": p})),
            )
            .await;
        assert_eq!(
            (r.status, r.body.len()),
            (StatusCode::UNAUTHORIZED, 0),
            "{u}"
        );
    }
    // token rotation: a second login of the same device invalidates the first token
    let t2 = w.login("alice").await;
    assert_ne!(t, t2);
    assert_eq!(
        w.send(anon(uri).header("x-emby-token", &t)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(anon(uri).header("x-emby-token", &t2)).await.status,
        StatusCode::OK
    );
    // login of bob with the same device id keeps alice's token valid (SEC-07)
    let _ = w.login("bob").await;
    assert_eq!(
        w.send(anon(uri).header("x-emby-token", &t2)).await.status,
        StatusCode::OK
    );
    // the store holds only a hash (SEC-06)
    let devices = DeviceRepo::list_seen_since(&w.repos, 0).unwrap();
    assert!(
        devices
            .iter()
            .all(|d| d.token_hash != t2 && d.token_hash.len() == 64)
    );
    // idle for 91 days: 401
    w.clock.fetch_add(91 * 24 * 3600 * 1000, Ordering::SeqCst);
    assert_eq!(
        w.send(anon(uri).header("x-emby-token", &t2)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn bad_input_is_problem_details_and_limits_hold() {
    let w = world();
    let t = w.login("alice").await;
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .header("content-type", "application/json"),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.headers["content-type"], "application/problem+json");
    assert_eq!(r.json()["status"], 400);
    assert_eq!(
        w.send(get("/Items?ParentId=not-an-id").token(&t))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.send(get("/Items?StartIndex=10000001").token(&t))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    // body limit on auth routes (64 KB)
    let big = json!({"Username": "a".repeat(70_000), "Pw": "x"});
    assert_eq!(
        w.send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(big)
        )
        .await
        .status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // 2,000-byte password is refused before hashing (SEC-04)
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "p".repeat(2000)})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn login_rate_limit_and_remote_lockout() {
    let w = world();
    let bad = || {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": "wrong"}))
    };
    // 10 per minute per IP, the 11th is 429 with Retry-After (SEC-17). LOCAL peers are never locked.
    for i in 0..10 {
        let r = w.send(bad().peer("192.168.1.9")).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    let r = w.send(bad().peer("192.168.1.9")).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key("retry-after"));
    // a spoofed X-Forwarded-For does not reset the bucket (SEC-18)
    let r = w
        .send(
            bad()
                .peer("192.168.1.9")
                .header("x-forwarded-for", "198.51.100.1"),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // after the window: failures from REMOTE lock the account for REMOTE logins only (SEC-19, SEC-97)
    w.clock.fetch_add(61_000, Ordering::SeqCst);
    assert_eq!(
        w.send(bad().peer("203.0.113.9")).await.status,
        StatusCode::UNAUTHORIZED
    );
    let good = || {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": "secret-pass"}))
    };
    let r = w.send(good().peer("198.51.100.77")).await;
    assert_eq!(r.status, StatusCode::OK, "another REMOTE IP is not locked");
    assert_eq!(
        w.send(good().peer("192.168.1.20")).await.status,
        StatusCode::OK,
        "LOCAL still works"
    );
}

#[tokio::test]
async fn passwordless_user_only_local() {
    let w = world();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "kid".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let login = |peer: &'static str| {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "kid", "Pw": ""}))
            .peer(peer)
    };
    assert_eq!(w.send(login("192.168.1.5")).await.status, StatusCode::OK);
    let r = w.send(login("198.51.100.5")).await;
    assert_eq!((r.status, r.body.len()), (StatusCode::UNAUTHORIZED, 0));
    // Users/Public is empty for REMOTE
    let r = w.send(anon("/Users/Public").peer("198.51.100.5")).await;
    assert_eq!(r.json(), json!([]));
}

/// What somebody without a password gets: the account list, an account that has none, a PIN.
async fn open_doors(w: &World, peer: &str, headers: &[(&'static str, &str)]) -> [bool; 3] {
    // Past the sign-in limits of the calls before.
    w.clock.fetch_add(61_000, Ordering::SeqCst);
    let ask = |mut r: Req<'static>| {
        for (k, v) in headers {
            r = r.header(k, v);
        }
        r.peer(peer)
    };
    let sign_in = |name: &str, pw: &str| {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": name, "Pw": pw}))
    };
    let list = w.send(ask(anon("/Users/Public"))).await;
    assert_eq!(list.status, StatusCode::OK);
    [
        list.json().as_array().is_some_and(|a| !a.is_empty()),
        w.send(ask(sign_in("kid", ""))).await.status == StatusCode::OK,
        w.send(ask(sign_in("alice", "4711"))).await.status == StatusCode::OK,
    ]
}

const HOME: [bool; 3] = [true; 3];
const OUTSIDE: [bool; 3] = [false; 3];

/// A world with `kid` (no password) and a PIN for `alice`, its core changed by `wrap`.
async fn household(wrap: impl FnOnce(engine_core::Core) -> engine_core::Core) -> World {
    let w = world_with(wrap);
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "kid".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let t = w.login("alice").await;
    let r = w
        .send(
            get(&format!("/Users/{}/EasyPassword", w.alice))
                .method(Method::POST)
                .token(&t)
                .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    w
}

/// The engine in a container: one card of `kind`, the default route over `gateway`, which answers with
/// the address of a bridge.
fn seen(kind: &str, own: &str, gateway: &str) -> engine_auth::Seen {
    engine_auth::Seen {
        kubernetes: false,
        host: false,
        links: Some(vec![engine_auth::Link {
            name: "eth0".into(),
            kind: kind.into(),
            addrs: vec![(own.parse().unwrap(), 16)],
        }]),
        gateways: vec![gateway.parse().unwrap()],
        arp: format!("head\n{gateway} 0x1 0x2 02:42:ac:12:00:01 * eth0\n"),
        hosts: format!("{own} 0123456789ab\n"),
    }
}

fn watch(seen: &engine_auth::Seen) -> engine_auth::NeighbourWatch {
    engine_auth::NeighbourWatch::fixed(engine_auth::Neighbours::judge(seen))
}

fn container(kind: &str, own: &str, gateway: &str) -> engine_auth::NeighbourWatch {
    watch(&seen(kind, own, gateway))
}

#[tokio::test]
async fn direct_use_at_home_stays_as_it_is() {
    let w = household(|c| c.with_neighbours(container("veth", "172.18.0.6", "172.18.0.1"))).await;
    for (peer, host) in [
        ("192.168.1.20", "192.168.1.30:8096"),
        ("192.168.1.20", "nas.local:8096"),
        ("192.168.1.20", "nas:8096"),
        // Published ports when the source address is lost: the gateway, or rootless the own address.
        ("172.18.0.1", "192.168.1.30:8096"),
        ("172.18.0.6", "192.168.1.30:8096"),
        ("127.0.0.1", "localhost:8096"),
        ("fd12::20", "[fd12::5]:8096"),
    ] {
        let got = open_doors(&w, peer, &[("host", host)]).await;
        assert_eq!(got, HOME, "{peer} asks {host}");
        let page = format!("http://{host}");
        let page = [("host", host), ("origin", page.as_str())];
        let got = open_doors(&w, peer, &page).await;
        assert_eq!(got, HOME, "the web interface at {host}");
    }
    // A browser on the server's own machine is the one case with this header and no proxy.
    let own = [
        ("host", "localhost:8096"),
        ("origin", "http://localhost:8096"),
        ("sec-fetch-site", "same-origin"),
    ];
    assert_eq!(open_doors(&w, "127.0.0.1", &own).await, HOME);
    assert_eq!(open_doors(&w, "172.18.0.1", &own).await, HOME);
    // Somebody else's page or app that talks to the server from a device at home.
    for more in [
        ("origin", "https://player.example"),
        ("origin", "http://localhost:4343"),
        ("origin", "null"),
        ("referer", "https://forum.example/thread"),
    ] {
        let got = open_doors(&w, "192.168.1.20", &[("host", "192.168.1.30:8096"), more]).await;
        assert_eq!(got, HOME, "{more:?}");
    }
}

#[tokio::test]
async fn a_browser_shows_that_a_proxy_stands_in_between() {
    let w = household(|c| c).await;
    for headers in [
        // HTTPS in the browser, and the engine speaks HTTP only.
        &[
            ("host", "192.168.1.30:8096"),
            ("sec-fetch-site", "same-origin"),
        ][..],
        &[("host", "engine:8096"), ("sec-fetch-site", "none")],
        // The proxy on the server's own machine: the page has another address than the request.
        &[
            ("host", "localhost:8096"),
            ("sec-fetch-site", "same-origin"),
            ("origin", "https://tv.example.org"),
        ],
        // Without HTTPS only the page's address tells.
        &[("host", "engine:8096"), ("origin", "http://tv.example.org")],
    ] {
        for peer in ["192.168.1.10", "127.0.0.1"] {
            let got = open_doors(&w, peer, headers).await;
            assert_eq!(got, OUTSIDE, "{peer} {headers:?}");
        }
    }
    // One such request says nothing about the next one from the same address.
    let plain = [("host", "192.168.1.30:8096")];
    assert_eq!(open_doors(&w, "192.168.1.10", &plain).await, HOME);
}

#[tokio::test]
async fn a_neighbour_container_without_a_forward_header_is_remote() {
    let host = [("host", "engine:8096")];
    let w = household(|c| c.with_neighbours(container("veth", "172.18.0.6", "172.18.0.1"))).await;
    assert_eq!(open_doors(&w, "172.18.0.2", &host).await, OUTSIDE);
    // Listed or not: the proxy itself is no viewer. With the header it says who is.
    let w = household(|c| {
        c.with_neighbours(container("veth", "172.18.0.6", "172.18.0.1"))
            .with_trusted_proxies(engine_auth::TrustedProxies::parse(&["172.18.0.0/16"]).unwrap())
    })
    .await;
    assert_eq!(open_doors(&w, "172.18.0.2", &host).await, OUTSIDE);
    assert_eq!(open_doors(&w, "172.18.0.1", &host).await, HOME, "gateway");
    for (client, want) in [("192.168.1.20", HOME), ("203.0.113.7", OUTSIDE)] {
        let said = [host[0], ("x-forwarded-for", client)];
        assert_eq!(open_doors(&w, "172.18.0.2", &said).await, want, "{client}");
    }
}

#[tokio::test]
async fn neighbours_in_the_home_network_are_viewers() {
    // macvlan, ipvlan (Unraid "br0"): the attached network is the home network.
    for kind in ["macvlan", "ipvlan"] {
        let w =
            household(|c| c.with_neighbours(container(kind, "192.168.1.60", "192.168.1.1"))).await;
        let host = [("host", "192.168.1.60:8096")];
        for peer in ["192.168.1.20", "192.168.1.1"] {
            assert_eq!(open_doors(&w, peer, &host).await, HOME, "{kind} {peer}");
        }
    }
}

/// Kubernetes, a kernel that says nothing, a network that may be the host's: what needs no password is
/// closed, a password works as at home (no lock after wrong ones, no remote right needed).
#[tokio::test]
async fn without_proof_of_home_only_a_password_opens() {
    let bridge = || seen("veth", "172.18.0.6", "172.18.0.1");
    let host = [("host", "192.168.1.30:8096")];
    for near in [
        engine_auth::Seen {
            kubernetes: true,
            ..bridge()
        },
        engine_auth::Seen {
            links: None,
            ..bridge()
        },
        engine_auth::Seen {
            arp: String::new(),
            ..bridge()
        },
    ] {
        let w = household(|c| c.with_neighbours(watch(&near))).await;
        let mut alice = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
        alice.enable_remote_access = false;
        UserRepo::set_policy(&w.repos, w.alice, alice).unwrap();
        // An address from elsewhere is in doubt only where nothing is known of the networks at all.
        let blind = near.kubernetes || near.links.is_none();
        let far = blind.then_some("192.168.1.20");
        if !blind {
            assert_eq!(open_doors(&w, "192.168.1.20", &host).await, HOME);
        }
        for peer in ["172.18.0.1", "172.18.0.2"].into_iter().chain(far) {
            assert_eq!(
                open_doors(&w, peer, &host).await,
                OUTSIDE,
                "{peer} {near:?}"
            );
            let sign_in = |name: &str, pw: &str| {
                get("/Users/AuthenticateByName")
                    .method(Method::POST)
                    .json(json!({"Username": name, "Pw": pw}))
                    .peer(peer)
            };
            let r = w.send(sign_in("alice", "wrong-pass")).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{peer}");
            let r = w.send(sign_in("alice", "secret-pass")).await;
            assert_eq!(r.status, StatusCode::OK, "{peer}");
            // The reason, the same for every name.
            for (name, pw) in [
                ("kid", ""),
                ("nobody", ""),
                ("alice", "4711"),
                ("bob", "4711"),
            ] {
                let r = w.send(sign_in(name, pw)).await;
                assert_eq!(r.status, StatusCode::FORBIDDEN, "{name}");
                assert_eq!(r.body, engine_core::HOME_UNSURE.as_bytes(), "{name}");
            }
        }
        assert_eq!(open_doors(&w, "127.0.0.1", &host).await, HOME, "{near:?}");
        assert_eq!(open_doors(&w, "203.0.113.7", &host).await, OUTSIDE);
    }
}

/// What counts as a missed rule for home: the hidden account list, a refused PIN, a refused account without
/// a password. Not a wrong password or an unknown name. Somebody surely at home ends it.
#[tokio::test]
async fn a_missed_rule_for_home_is_noted_until_somebody_is_surely_at_home() {
    // The home network, and a container network of which nothing is proven.
    let card = |name: &str, kind: &str, own: &str, len| engine_auth::Link {
        name: name.into(),
        kind: kind.into(),
        addrs: vec![(own.parse().unwrap(), len)],
    };
    let near = std::sync::Arc::new(watch(&engine_auth::Seen {
        links: Some(vec![
            card("eth0", "macvlan", "192.168.1.60", 24),
            card("eth1", "veth", "172.20.0.5", 16),
        ]),
        gateways: vec!["192.168.1.1".parse().unwrap()],
        ..engine_auth::Seen::default()
    }));
    let w = household(|c| {
        c.with_neighbours(std::sync::Arc::clone(&near))
            .with_trusted_proxies(engine_auth::TrustedProxies::parse(&["192.168.1.10"]).unwrap())
    })
    .await;
    let host = [("host", "192.168.1.30:8096")];
    let day = 24 * 3_600_000;
    let noted = || near.doubt().shown(w.clock.load(Ordering::SeqCst) + day);
    // Directly, or through a proxy that sees no more than a gateway.
    let sign_in = |name: &str, pw: &str, proxy: bool| {
        w.clock.fetch_add(10_000, Ordering::SeqCst);
        let r = get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": name, "Pw": pw}));
        w.send(if proxy {
            r.header("x-forwarded-for", "172.20.0.1")
                .peer("192.168.1.10")
        } else {
            r.peer("172.20.0.9")
        })
    };
    for proxy in [false, true] {
        for (name, pw) in [
            ("alice", "secret-pass"),
            ("alice", "wrong-pass"),
            ("nobody", ""),
            ("alice", ""),
            ("kid", "4711"),
        ] {
            sign_in(name, pw, proxy).await;
            assert!(!noted(), "{name} {pw:?} missed nothing");
        }
        w.clock.fetch_add(61_000, Ordering::SeqCst);
    }
    for (name, pw) in [("kid", ""), ("alice", "4711")] {
        sign_in(name, pw, false).await;
        assert!(noted(), "{name} {pw:?}");
        assert_eq!(open_doors(&w, "203.0.113.7", &host).await, OUTSIDE);
        assert_eq!(open_doors(&w, "127.0.0.1", &host).await, HOME);
        assert!(
            noted(),
            "somebody outside or on the server itself says nothing"
        );
        assert_eq!(open_doors(&w, "192.168.1.20", &host).await, HOME);
        assert!(!noted(), "the address arrives");
    }
    let r = w.send(anon("/Users/Public").peer("172.20.0.9")).await;
    assert_eq!(r.json(), json!([]));
    assert!(noted(), "the account list");
    assert_eq!(open_doors(&w, "192.168.1.20", &host).await, HOME);
    // Through the proxy the visitors by IPv6 have lost their address, those by IPv4 have not.
    let at_home = [host[0], ("x-forwarded-for", "192.168.1.20")];
    for (name, pw) in [("kid", ""), ("alice", "4711")] {
        sign_in(name, pw, true).await;
        assert!(noted(), "{name} {pw:?}");
        assert_eq!(open_doors(&w, "192.168.1.10", &at_home).await, HOME);
        assert!(noted(), "that one arrives says nothing about the others");
        w.clock.fetch_add(8 * day, Ordering::SeqCst);
        assert!(!noted(), "a week without anybody");
    }
    // Everybody has a password: nobody has to change anything any more.
    let kid = UserRepo::by_name(&w.repos, "kid").unwrap().unwrap().id;
    let hash = UserRepo::get(&w.repos, w.alice)
        .unwrap()
        .unwrap()
        .password_hash;
    UserRepo::set_password_hash(&w.repos, kid, hash).unwrap();
    let r = w.send(anon("/Users/Public").peer("172.20.0.9")).await;
    assert_eq!(r.json(), json!([]));
    sign_in("alice", "4711", false).await;
    sign_in("alice", "4711", true).await;
    assert!(!noted(), "no account without a password");
}

/// Which requests show a proxy whose visitors can not be told apart, and which end that.
#[tokio::test]
async fn a_proxy_that_is_not_listed_or_names_nobody_is_noted() {
    use engine_auth::Lost;
    let near = std::sync::Arc::new(container("veth", "172.18.0.6", "172.18.0.1"));
    let w = household(|c| {
        c.with_neighbours(std::sync::Arc::clone(&near))
            .with_trusted_proxies(engine_auth::TrustedProxies::parse(&["172.18.0.2"]).unwrap())
    })
    .await;
    let ask = async |peer: &str, headers: &[(&'static str, &str)]| {
        let mut r = anon("/Users/Public").peer(peer);
        for (k, v) in headers {
            r = r.header(k, v);
        }
        w.send(r).await;
        let seen = near.lost_proxies().shown(w.clock.load(Ordering::SeqCst));
        seen.map(|p| (p.addr.to_string(), p.why))
    };
    let home = ("host", "192.168.1.30:8096");
    let xff = ("x-forwarded-for", "203.0.113.7");
    let unlisted = |a: &str| Some((a.to_owned(), Lost::Unlisted));
    let quiet = |a: &str| Some((a.to_owned(), Lost::Quiet));
    for (peer, headers) in [
        ("192.168.1.20", &[home][..]),
        ("192.168.1.20", &[("host", "tv.example.org:8096")]),
        ("172.18.0.3", &[("host", "engine:8096")]),
        ("172.18.0.2", &[home, xff]),
        ("203.0.113.7", &[home, ("x-forwarded-for", "192.168.1.5")]),
    ] {
        assert_eq!(ask(peer, headers).await, None, "{peer} {headers:?}");
    }
    assert_eq!(
        ask("192.168.1.10", &[home, xff]).await,
        unlisted("192.168.1.10")
    );
    assert_eq!(
        ask("172.18.0.3", &[home, xff]).await,
        unlisted("172.18.0.3")
    );
    let name = [("host", "tv.example.org")];
    assert_eq!(ask("172.18.0.2", &name).await, quiet("172.18.0.2"));
    assert_eq!(ask("192.168.1.20", &[home]).await, quiet("172.18.0.2"));
    assert_eq!(ask("172.18.0.2", &[name[0], xff]).await, None, "works now");
    let https = [home, ("sec-fetch-site", "same-origin")];
    assert_eq!(ask("192.168.1.10", &https).await, quiet("192.168.1.10"));
}

/// The television at home calls the server directly, the others come through a proxy that loses their
/// addresses: that the first way works says nothing about the second.
#[tokio::test]
async fn a_direct_call_does_not_end_the_doubt_about_a_proxy() {
    let near = std::sync::Arc::new(container("veth", "172.18.0.6", "172.18.0.1"));
    let w = household(|c| {
        c.with_neighbours(std::sync::Arc::clone(&near))
            .with_trusted_proxies(engine_auth::TrustedProxies::parse(&["172.18.0.2"]).unwrap())
    })
    .await;
    let host = ("host", "192.168.1.30:8096");
    let day = 24 * 3_600_000;
    let noted = || near.doubt().shown(w.clock.load(Ordering::SeqCst) + day);
    let lost = [host, ("x-forwarded-for", "172.18.0.1")];
    assert_eq!(open_doors(&w, "172.18.0.2", &lost).await, OUTSIDE);
    assert!(noted());
    assert_eq!(open_doors(&w, "192.168.1.20", &[host]).await, HOME);
    assert!(noted(), "another way");
    let named = [host, ("x-forwarded-for", "192.168.1.20")];
    assert_eq!(open_doors(&w, "172.18.0.2", &named).await, HOME);
    assert!(noted(), "whoever is named as the gateway is still lost");
}

/// A range in `trusted_proxies` that holds the home network too: whoever is named from there may be a proxy.
#[tokio::test]
async fn a_listed_range_that_holds_viewers_is_noted() {
    let near = std::sync::Arc::new(engine_auth::NeighbourWatch::fixed(
        engine_auth::Neighbours::default(),
    ));
    let w = household(|c| {
        c.with_neighbours(std::sync::Arc::clone(&near))
            .with_trusted_proxies(engine_auth::TrustedProxies::parse(&["192.168.1.0/24"]).unwrap())
    })
    .await;
    let ask = async |xff: &str| {
        let r = anon("/Users/Public")
            .peer("192.168.1.10")
            .header("x-forwarded-for", xff);
        w.send(r).await;
        near.lost_proxies().shown(w.clock.load(Ordering::SeqCst))
    };
    for named in ["203.0.113.7", "192.168.2.20", "127.0.0.1", "172.18.0.1"] {
        assert!(ask(named).await.is_none(), "{named}");
    }
    let seen = ask("192.168.1.20").await.expect("somebody of the range");
    assert_eq!(seen.addr.to_string(), "192.168.1.10");
    assert_eq!(seen.why, engine_auth::Lost::Range);
    assert!(
        ask("203.0.113.7").await.is_some(),
        "the range is still there"
    );
}

/// An account without a password is open at home only, whatever opened the door: a session from before, a
/// code. Where nobody can tell, it stays closed; an account with a password notices nothing.
#[tokio::test]
async fn an_account_without_a_password_needs_a_sure_home_on_every_way() {
    let pods = engine_auth::Seen {
        kubernetes: true,
        ..seen("veth", "172.18.0.6", "172.18.0.1")
    };
    let docker = seen("veth", "172.18.0.6", "172.18.0.1");
    for (near, sure) in [(docker, true), (pods, false)] {
        let w = household(|c| c.with_neighbours(watch(&near))).await;
        let want = |name: &str, peer: &str| {
            if sure || name == "alice" || peer == "127.0.0.1" {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        };
        for (name, pw) in [("kid", ""), ("alice", "secret-pass")] {
            let r = w
                .send(
                    get("/Users/AuthenticateByName")
                        .method(Method::POST)
                        .json(json!({"Username": name, "Pw": pw}))
                        .peer("127.0.0.1"),
                )
                .await;
            let token = r.json()["AccessToken"].as_str().unwrap().to_owned();
            for peer in ["192.168.1.20", "172.18.0.1", "127.0.0.1"] {
                let r = w.send(get("/Users/Me").token(&token).peer(peer)).await;
                assert_eq!(r.status, want(name, peer), "session of {name} at {peer}");
                let r = w.send(anon("/QuickConnect/Initiate").peer(peer)).await;
                let (code, secret) = (r.json()["Code"].clone(), r.json()["Secret"].clone());
                let uri = format!("/QuickConnect/Authorize?code={}", code.as_str().unwrap());
                let yes = get(&uri)
                    .method(Method::POST)
                    .token(&token)
                    .peer("127.0.0.1");
                assert_eq!(w.send(yes).await.status, StatusCode::OK);
                let collect = anon("/Users/AuthenticateWithQuickConnect")
                    .method(Method::POST)
                    .json(json!({"Secret": secret}))
                    .peer(peer);
                let r = w.send(collect).await;
                assert_eq!(r.status, want(name, peer), "code of {name} at {peer}");
                w.clock.fetch_add(61_000, Ordering::SeqCst);
            }
        }
    }
}

/// Known limits, as docs/LIMITATIONS.md says them. Whoever closes one changes this test and the page.
#[tokio::test]
async fn known_limits_of_telling_a_quiet_proxy_from_a_viewer() {
    let w = household(|c| c.with_neighbours(container("veth", "172.18.0.6", "172.18.0.1"))).await;
    // A proxy on another machine that calls the server by its home address: the browser over HTTPS is
    // told, each request for itself; an app or curl on the same way is not.
    let host = ("host", "192.168.1.30:8096");
    let browser = [host, ("sec-fetch-site", "same-origin")];
    assert_eq!(open_doors(&w, "192.168.1.10", &browser).await, OUTSIDE);
    assert_eq!(open_doors(&w, "192.168.1.10", &[host]).await, HOME);
    // A proxy that passes the visitor's Host on: the visitor chooses what is written there.
    let real = [("host", "tv.example.org")];
    assert_eq!(open_doors(&w, "192.168.1.10", &real).await, OUTSIDE);
    for made_up in ["nas", "localhost"] {
        let got = open_doors(&w, "192.168.1.10", &[("host", made_up)]).await;
        assert_eq!(got, HOME, "{made_up}");
    }
    // Everybody whose address was lost on the way (a tunnel on the host, Docker's port proxy for IPv6)
    // has the gateway's, like a browser on the server's own machine.
    let own = [("host", "localhost:8096")];
    assert_eq!(open_doors(&w, "172.18.0.1", &own).await, HOME);
}

/// Unraid "br0" or Synology: the default route over the home router, and a container network beside it.
fn nas(kind: &str) -> engine_auth::NeighbourWatch {
    let card = |name: &str, kind: &str, own: &str, len| engine_auth::Link {
        name: name.into(),
        kind: kind.into(),
        addrs: vec![(own.parse().unwrap(), len)],
    };
    watch(&engine_auth::Seen {
        kubernetes: false,
        host: false,
        links: Some(vec![
            card("eth0", kind, "192.168.1.60", 24),
            card("eth1", "veth", "172.20.0.5", 16),
        ]),
        gateways: vec!["192.168.1.1".parse().unwrap()],
        arp: "head\n192.168.1.1 0x1 0x2 3c:a6:2f:11:22:33 * eth0\n\
              172.20.0.1 0x1 0x2 5e:11:22:33:44:55 * eth1\n"
            .into(),
        hosts: "192.168.1.60 0123456789ab\n172.20.0.5 0123456789ab\n".into(),
    })
}

/// The ways a household and a stranger reach the server, one row each: what somebody without a password
/// gets. `Caddy` is a listed proxy that names its client.
#[tokio::test]
async fn who_counts_as_at_home() {
    let bridge = || container("veth", "172.18.0.6", "172.18.0.1");
    let listed = || engine_auth::TrustedProxies::parse(&["172.18.0.0/16"]).unwrap();
    let ip = "192.168.1.30:8096";
    let domain = "tv.example.org";
    let worlds = [
        (
            "container",
            household(|c| c.with_neighbours(bridge()).with_trusted_proxies(listed())).await,
        ),
        ("no container", household(|c| c).await),
        (
            "macvlan + bridge",
            household(|c| c.with_neighbours(nas("macvlan"))).await,
        ),
        (
            "ipvlan + bridge",
            household(|c| c.with_neighbours(nas("ipvlan"))).await,
        ),
    ];
    // (case, where, peer, host, named client, what opens)
    let rows = [
        ("home by IP", "container", "192.168.1.20", ip, None, HOME),
        ("home by IP", "no container", "192.168.1.20", ip, None, HOME),
        (
            "home by IP",
            "macvlan + bridge",
            "192.168.1.20",
            ip,
            None,
            HOME,
        ),
        (
            "home by IP",
            "ipvlan + bridge",
            "192.168.1.20",
            ip,
            None,
            HOME,
        ),
        (
            "home through Caddy",
            "container",
            "172.18.0.2",
            domain,
            Some("192.168.1.20"),
            HOME,
        ),
        (
            "home through Caddy",
            "no container",
            "127.0.0.1",
            domain,
            Some("192.168.1.20"),
            HOME,
        ),
        (
            "home by IPv6",
            "container",
            "fd12::20",
            "[fd12::5]:8096",
            None,
            HOME,
        ),
        (
            "home by IPv6",
            "no container",
            "fe80::20",
            "[fd12::5]:8096",
            None,
            HOME,
        ),
        (
            "home by public IPv6",
            "no container",
            "2001:db8::20",
            "[2001:db8::5]:8096",
            None,
            OUTSIDE,
        ),
        (
            "the container network's gateway",
            "container",
            "172.18.0.1",
            ip,
            None,
            HOME,
        ),
        (
            "outside through Caddy",
            "container",
            "172.18.0.2",
            domain,
            Some("203.0.113.7"),
            OUTSIDE,
        ),
        (
            "outside through Caddy",
            "no container",
            "127.0.0.1",
            domain,
            Some("203.0.113.7"),
            OUTSIDE,
        ),
        (
            "a proxy that names nobody",
            "container",
            "172.18.0.2",
            "engine:8096",
            None,
            OUTSIDE,
        ),
        (
            "a proxy that names nobody",
            "macvlan + bridge",
            "172.20.0.2",
            "engine:8096",
            None,
            OUTSIDE,
        ),
        (
            "a proxy that names nobody",
            "ipvlan + bridge",
            "172.20.0.2",
            "engine:8096",
            None,
            OUTSIDE,
        ),
        (
            "a tunnel in front of Caddy",
            "container",
            "172.18.0.2",
            domain,
            Some("172.18.0.5"),
            OUTSIDE,
        ),
        (
            "Caddy sees only the gateway",
            "container",
            "172.18.0.2",
            domain,
            Some("172.18.0.1"),
            OUTSIDE,
        ),
        (
            "a tunnel in front of Caddy",
            "no container",
            "127.0.0.1",
            domain,
            Some("127.0.0.1"),
            OUTSIDE,
        ),
        (
            "a gateway only guessed",
            "macvlan + bridge",
            "172.20.0.1",
            ip,
            None,
            OUTSIDE,
        ),
        (
            "outside to the port",
            "container",
            "203.0.113.7",
            ip,
            None,
            OUTSIDE,
        ),
        (
            "outside to the port",
            "no container",
            "203.0.113.7",
            ip,
            None,
            OUTSIDE,
        ),
        (
            "outside to the port",
            "macvlan + bridge",
            "203.0.113.7",
            ip,
            None,
            OUTSIDE,
        ),
        (
            "outside to the port by IPv6",
            "container",
            "2001:db8:9::7",
            "[2001:db8::5]:8096",
            None,
            OUTSIDE,
        ),
    ];
    for (case, place, peer, host, client, want) in rows {
        let w = &worlds.iter().find(|w| w.0 == place).unwrap().1;
        let mut headers = vec![("host", host)];
        headers.extend(client.map(|c| ("x-forwarded-for", c)));
        assert_eq!(open_doors(w, peer, &headers).await, want, "{case}, {place}");
    }
}

#[tokio::test]
async fn a_proxy_listed_by_its_address_is_no_viewer() {
    let list = ["192.168.1.10", "192.168.2.0/24"];
    let w =
        household(|c| c.with_trusted_proxies(engine_auth::TrustedProxies::parse(&list).unwrap()))
            .await;
    let host = [("host", "192.168.1.30:8096")];
    assert_eq!(open_doors(&w, "192.168.1.10", &host).await, OUTSIDE);
    // A listed range may hold viewers too.
    assert_eq!(open_doors(&w, "192.168.2.20", &host).await, HOME);
    assert_eq!(open_doors(&w, "127.0.0.1", &host).await, HOME);
}

#[tokio::test]
async fn quick_connect_flow_and_limits() {
    let w = world();
    let t = w.login("alice").await;
    assert_eq!(
        w.send(anon("/QuickConnect/Enabled")).await.json(),
        json!(true)
    );
    let r = w
        .send(anon("/QuickConnect/Initiate").header(
            "authorization",
            r#"MediaBrowser Client="TV", Device="Telly", DeviceId="tv-1", Version="2""#,
        ))
        .await;
    let j = r.json();
    let (secret, code) = (
        j["Secret"].as_str().unwrap().to_owned(),
        j["Code"].as_str().unwrap().to_owned(),
    );
    assert_eq!(code.len(), 6);
    // not yet approved
    let r = w
        .send(anon(&format!("/QuickConnect/Connect?secret={secret}")))
        .await;
    assert_eq!(r.json()["Authenticated"], false);
    // the code alone yields nothing (SEC-12)
    let r = w
        .send(
            anon("/Users/AuthenticateWithQuickConnect")
                .method(Method::POST)
                .json(json!({"Secret": code})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // the signed-in user approves; the secret holder collects once
    assert_eq!(
        w.send(
            get(&format!("/QuickConnect/Authorize?code={code}"))
                .method(Method::POST)
                .token(&t)
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        w.send(anon(&format!("/QuickConnect/Connect?secret={secret}")))
            .await
            .json()["Authenticated"],
        true
    );
    let r = w
        .send(
            anon("/Users/AuthenticateWithQuickConnect")
                .method(Method::POST)
                .json(json!({"Secret": secret})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["User"]["Name"], "alice");
    let new_token = j["AccessToken"].as_str().unwrap().to_owned();
    assert_eq!(
        w.send(get("/UserViews").token(&new_token)).await.status,
        StatusCode::OK
    );
    let r = w
        .send(
            anon("/Users/AuthenticateWithQuickConnect")
                .method(Method::POST)
                .json(json!({"Secret": secret})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "second collection");
    // SEC-91: a code expires after the TTL; the sweep removes it
    let _ = w.send(anon("/QuickConnect/Initiate")).await;
    w.clock.fetch_add(5 * 60_000 + 60_000, Ordering::SeqCst);
    assert_eq!(w.core.sweep(), 1);
}

/// As Jellyfin answers: apps read a 401 as "signed out", so a mistyped code must not be one.
#[tokio::test]
async fn quick_connect_wrong_or_dead_code_is_404() {
    let w = world();
    let t = w.login("alice").await;
    let approve = |code: String, token: &str| {
        get(&format!("/QuickConnect/Authorize?code={code}"))
            .method(Method::POST)
            .token(token)
    };
    let new_code = |j: serde_json::Value| j["Code"].as_str().unwrap().to_owned();
    let code = new_code(w.send(anon("/QuickConnect/Initiate")).await.json());
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for c in [wrong, ""] {
        let r = w.send(approve(c.to_owned(), &t)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "code {c:?}");
    }
    // an approved code is gone for everybody else
    let r = w.send(approve(code.clone(), &t)).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(approve(code, &t)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // expired, not swept yet
    let code = new_code(w.send(anon("/QuickConnect/Initiate")).await.json());
    w.clock.fetch_add(5 * 60_000 + 1_000, Ordering::SeqCst);
    let r = w.send(approve(code.clone(), &t)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // without a sign-in it stays 401
    let r = w
        .send(anon(&format!("/QuickConnect/Authorize?code={code}")).method(Method::POST))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn quick_connect_switched_off_says_so() {
    let w = world_without_quick_connect();
    let t = w.login("alice").await;
    let r = w.send(anon("/QuickConnect/Enabled")).await;
    assert_eq!(r.json(), json!(false));
    for r in [
        get("/QuickConnect/Authorize?code=123456")
            .method(Method::POST)
            .token(&t),
        anon("/QuickConnect/Initiate").method(Method::POST),
        anon("/QuickConnect/Connect?secret=x"),
    ] {
        let uri = r.uri.clone();
        let r = w.send(r).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(r.body, b"Quick connect is disabled", "{uri}");
    }
}

#[tokio::test]
async fn quick_connect_poll_limits() {
    let w = world();
    let r = w.send(anon("/QuickConnect/Initiate")).await;
    let secret = r.json()["Secret"].as_str().unwrap().to_owned();
    // SEC-78: polling every 5 s for 4.5 minutes never gets 429 (the code lives 5 min)
    for _ in 0..54 {
        let r = w
            .send(anon(&format!("/QuickConnect/Connect?secret={secret}")))
            .await;
        assert_eq!(r.status, StatusCode::OK);
        w.clock.fetch_add(5_000, Ordering::SeqCst);
    }
    // SEC-79: the 121st poll in a minute from one IP with unknown secrets is 429
    w.clock.fetch_add(120_000, Ordering::SeqCst);
    let mut last = StatusCode::OK;
    for i in 0..121 {
        last = w
            .send(anon(&format!("/QuickConnect/Connect?secret=unknown{i}")))
            .await
            .status;
        if i < 120 {
            assert_eq!(last, StatusCode::NOT_FOUND, "poll {i}");
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn stream_never_leaves_the_library_root() {
    let w = world();
    let t = w.login("alice").await;
    // a file row whose name climbs out of the root resolves outside it: refused (SEC-21)
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: w.root.join("movies"),
    };
    let up = ItemUpsert {
        library: w.lib_movies,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: "movie:evil".into(),
        content_key: "movie:evil".into(),
        title: "Evil".into(),
        original_title: None,
        sort_title: "evil".into(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![FileUpsert {
            dir,
            name: "../outside.mkv".into(),
            size: 5,
            mtime_ns: 1,
            created_ms: None,
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 1,
            media: None,
            existing_file: None,
        }],
    };
    let ids = ItemRepo::upsert_batch(&w.repos, vec![up]).expect("the fake accepts a name with ..");
    let r = w
        .send(get(&format!("/Videos/{}/stream?static=true", ids[0])).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // request values never name a file: a path in mediaSourceId is not an id
    let r = w
        .send(
            get(&format!(
                "/Videos/{}/stream?mediaSourceId=../../etc/passwd",
                w.movie
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(
            get(&format!(
                "/Videos/{}/stream?mediaSourceId={}",
                w.movie, w.ep1_file
            ))
            .token(&t),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "a file of another item is not a source of this item"
    );
}
