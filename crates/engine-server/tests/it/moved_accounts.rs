//! Accounts without a password, over every way in. Somebody who came from another server without one is
//! closed until a first password, also on a server that let them in before (a database as 0.1.0-rc.1.155
//! left it, schema 53). Somebody the administrator made without one is open at home with an empty field.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use engine_server::{App, Config, boot_with_key, cli, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const HOME: [u8; 4] = [192, 168, 1, 20];
/// Another device at home: ten wrong tries a minute are all one address has.
const ELSEWHERE: [u8; 4] = [192, 168, 1, 30];
const AWAY: [u8; 4] = [203, 0, 113, 9];
const ADMIN_PW: &str = "correct horse";

async fn call(
    app: &Router,
    m: Method,
    uri: &str,
    peer: [u8; 4],
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    // Signed in, the token alone names the device. Else one per body: no sign-in replaces another's.
    let who = if token.is_empty() {
        format!(
            r#"MediaBrowser Client="T", Device="M", DeviceId="d-{}", Version="1""#,
            short(&body)
        )
    } else {
        format!("Bearer {token}")
    };
    let mut b = Request::builder()
        .method(m)
        .uri(uri)
        .header("authorization", who)
        .extension(ConnectInfo(SocketAddr::from((peer, 50_000))));
    if !token.is_empty() {
        b = b.header("x-emby-token", token);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        b = b.header("content-type", "application/json");
        Body::from(body.to_string())
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn short(v: &Value) -> String {
    v.to_string()
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
        .to_string()
}

/// The ways that take a name and a password.
#[derive(Clone, Copy, Debug)]
enum Way {
    Swiftly,
    Jellyfin,
    Seerr,
    Music,
}

/// Whether that way lets `name` in with `pw`.
async fn lets_in(app: &Router, way: Way, name: &str, pw: &str, peer: [u8; 4]) -> bool {
    match way {
        Way::Swiftly => {
            let b = json!({"username": name, "password": pw, "deviceId": format!("v1-{name}"), "deviceName": "t", "client": "t"});
            call(app, Method::POST, "/swiftly/v1/auth/login", peer, "", b)
                .await
                .0
                == StatusCode::OK
        }
        Way::Jellyfin => jellyfin(app, name, pw, peer).await.is_some(),
        Way::Seerr => {
            let b = json!({"username": name, "password": pw});
            call(app, Method::POST, "/api/v1/auth/jellyfin", peer, "", b)
                .await
                .0
                == StatusCode::OK
        }
        Way::Music => music(app, &format!("u={name}&p={}", pw.replace(' ', "%20")), peer).await,
    }
}

/// The token of a sign-in like a Jellyfin app does it.
async fn jellyfin(app: &Router, name: &str, pw: &str, peer: [u8; 4]) -> Option<String> {
    let (st, v) = call(
        app,
        Method::POST,
        "/Users/AuthenticateByName",
        peer,
        "",
        json!({"Username": name, "Pw": pw}),
    )
    .await;
    (st == StatusCode::OK).then(|| v["AccessToken"].as_str().unwrap().to_owned())
}

/// Whether a music app gets in with these parameters.
async fn music(app: &Router, credentials: &str, peer: [u8; 4]) -> bool {
    let uri = format!("/rest/ping?{credentials}&v=1.16.1&c=car&f=json");
    let (st, v) = call(app, Method::GET, &uri, peer, "", Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    match v["subsonic-response"]["status"].as_str() {
        Some("ok") => true,
        Some("failed") => false,
        _ => panic!("no answer for a music app: {v}"),
    }
}

async fn new_app_password(app: &Router, person: &str) -> String {
    let uri = format!(
        "/rest/swiftlyCreateAppPassword?u=alice&p=correct%20horse&user={person}&name=car&v=1.16.1&c=t&f=json"
    );
    let (_, v) = call(app, Method::GET, &uri, HOME, "", Value::Null).await;
    v["subsonic-response"]["appPassword"]["secret"]
        .as_str()
        .unwrap_or_else(|| panic!("{v}"))
        .to_owned()
}

/// Whether Quick Connect hands `peer` a session of the person behind `token`.
async fn quick_connect(app: &Router, token: &str, peer: [u8; 4]) -> bool {
    let (st, v) = call(
        app,
        Method::POST,
        "/QuickConnect/Initiate",
        peer,
        "",
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (code, secret) = (v["Code"].as_str().unwrap(), v["Secret"].as_str().unwrap());
    let uri = format!("/QuickConnect/Authorize?code={code}");
    if call(app, Method::POST, &uri, HOME, token, Value::Null)
        .await
        .0
        != StatusCode::OK
    {
        return false;
    }
    let b = json!({"Secret": secret});
    call(
        app,
        Method::POST,
        "/Users/AuthenticateWithQuickConnect",
        peer,
        "",
        b,
    )
    .await
    .0 == StatusCode::OK
}

struct World {
    cfg: Config,
    /// What `anna` held before the update.
    token: String,
    app_password: String,
    app: App,
    _tmp: tempfile::TempDir,
}

fn start(cfg: &Config) -> App {
    boot_with_key(cfg, default_scanner(), None)
}

fn db(cfg: &Config) -> rusqlite::Connection {
    rusqlite::Connection::open(cfg.db_path()).unwrap()
}

/// A server run by `alice` where these people were made without a password.
async fn install(people: &[&str]) -> (tempfile::TempDir, Config, App, String) {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        admin_user: Some("alice".into()),
        admin_password: Some(ADMIN_PW.into()),
        ..Config::default()
    };
    let app = start(&cfg);
    let root = jellyfin(&app.router, "alice", ADMIN_PW, HOME)
        .await
        .unwrap();
    for name in people {
        make(&app.router, &root, name).await;
    }
    (tmp, cfg, app, root)
}

/// The id of a new person without a password.
async fn make(app: &Router, root: &str, name: &str) -> String {
    let uri = "/swiftly/v1/admin/users";
    let (st, v) = call(app, Method::POST, uri, HOME, root, json!({"name": name})).await;
    assert!(st.is_success(), "{st}");
    v["id"].as_str().unwrap().to_owned()
}

/// The secret of a new link for that person.
async fn invite(app: &Router, root: &str, id: &str) -> String {
    let uri = "/swiftly/v1/admin/invites";
    let (st, v) = call(app, Method::POST, uri, HOME, root, json!({"userIds": [id]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["invites"][0]["token"].as_str().unwrap().to_owned()
}

async fn claim(app: &Router, link: &str, pw: &str) -> StatusCode {
    let uri = format!("/swiftly/v1/invites/{link}/claim");
    call(app, Method::POST, &uri, AWAY, "", json!({"password": pw}))
        .await
        .0
}

/// `alice` runs the server. `anna` and the administrator `vera` moved here without a password (an app of
/// Vera's wrote its own configuration over the mark), `kim` was made without one on purpose and is known
/// to the old server too. Then the update.
async fn world() -> World {
    let (tmp, cfg, app, root) = install(&["anna", "vera", "kim"]).await;
    let token = jellyfin(&app.router, "anna", "", HOME).await.unwrap();
    let app_password = new_app_password(&app.router, "anna").await;
    assert!(music(&app.router, &format!("u=anna&p={app_password}"), HOME).await);
    let (_, me) = call(
        &app.router,
        Method::GET,
        "/Users/Me",
        HOME,
        &token,
        Value::Null,
    )
    .await;
    let uri = format!("/Users/{}/EasyPassword", me["Id"].as_str().unwrap());
    let (st, _) = call(
        &app.router,
        Method::POST,
        &uri,
        HOME,
        &root,
        json!({"NewPw": "4711"}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    app.close();
    drop(app);
    db(&cfg)
        .execute_batch(
            "UPDATE user SET config = '{\"imported_from\":\"jellyfin\",\"password_reset_required\":false}' WHERE name = 'anna';
             UPDATE user SET config = '{\"PlayDefaultAudioTrack\":true}', policy = json_set(policy, '$.is_administrator', json('true')) WHERE name = 'vera';
             INSERT INTO user_alias(alias, user_id, source, created_at) SELECT randomblob(16), id, 'jellyfin', created_at FROM user WHERE name IN ('anna', 'vera');
             INSERT INTO user_alias(alias, user_id, source, created_at) SELECT randomblob(16), id, 'jellyfin', created_at + 60000 FROM user WHERE name = 'kim';
             PRAGMA user_version = 53;",
        )
        .unwrap();
    let app = start(&cfg);
    World {
        cfg,
        token,
        app_password,
        app,
        _tmp: tmp,
    }
}

/// Anything typed, nothing typed, at home and away: the way stays shut for both who moved.
async fn shut(way: Way) {
    let w = world().await;
    for name in ["anna", "vera"] {
        for pw in ["", "anything"] {
            for peer in [HOME, AWAY] {
                assert!(
                    !lets_in(&w.app.router, way, name, pw, peer).await,
                    "{way:?}: {name} got in with {pw:?} from {peer:?}"
                );
            }
        }
    }
    assert!(
        lets_in(&w.app.router, way, "alice", ADMIN_PW, HOME).await,
        "{way:?}: a right password still works"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_people_are_shut_out_of_the_swiftly_sign_in() {
    shut(Way::Swiftly).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_people_are_shut_out_of_the_jellyfin_sign_in() {
    shut(Way::Jellyfin).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_people_are_shut_out_of_the_seerr_sign_in() {
    shut(Way::Seerr).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_people_are_shut_out_of_the_music_apps() {
    shut(Way::Music).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_of_moved_people_end_with_the_update() {
    let w = world().await;
    let (st, _) = call(
        &w.app.router,
        Method::GET,
        "/Users/Me",
        HOME,
        &w.token,
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_people_are_shut_out_of_quick_connect() {
    let w = world().await;
    for peer in [HOME, AWAY] {
        assert!(!quick_connect(&w.app.router, &w.token, peer).await);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pin_of_a_moved_person_opens_nothing() {
    let w = world().await;
    for way in [Way::Jellyfin, Way::Swiftly, Way::Seerr] {
        assert!(
            !lets_in(&w.app.router, way, "anna", "4711", HOME).await,
            "{way:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn app_passwords_of_moved_people_end_and_a_new_one_opens_nothing() {
    let w = world().await;
    let new = new_app_password(&w.app.router, "anna").await;
    for secret in [&w.app_password, &new] {
        for c in [format!("u=anna&p={secret}"), format!("apiKey={secret}")] {
            for peer in [HOME, AWAY] {
                assert!(
                    !music(&w.app.router, &c, peer).await,
                    "an app password opened a closed account"
                );
            }
        }
    }
    let kims = new_app_password(&w.app.router, "kim").await;
    assert!(
        music(&w.app.router, &format!("u=kim&p={kims}"), HOME).await,
        "others keep theirs"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_link_only_the_new_password_opens_and_nothing_old_comes_back() {
    let w = world().await;
    let app = &w.app.router;
    let root = jellyfin(app, "alice", ADMIN_PW, HOME).await.unwrap();
    let (_, all) = call(
        app,
        Method::GET,
        "/swiftly/v1/admin/users",
        HOME,
        &root,
        Value::Null,
    )
    .await;
    let all = all
        .as_array()
        .or_else(|| all["users"].as_array())
        .unwrap()
        .clone();
    for name in ["anna", "vera"] {
        let p = all.iter().find(|u| u["name"] == name).unwrap();
        assert_eq!(p["passwordMissing"], true, "{p}");
        // Made while the account is closed: the first password must not bring it to life.
        let app_password = new_app_password(app, name).await;
        let (st, v) = call(
            app,
            Method::POST,
            "/swiftly/v1/admin/invites",
            HOME,
            &root,
            json!({"userIds": [p["id"]]}),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let link = v["invites"][0]["token"].as_str().unwrap();
        let new = format!("{name} has her own word");
        let uri = format!("/swiftly/v1/invites/{link}/claim");
        let (st, _) = call(app, Method::POST, &uri, AWAY, "", json!({"password": new})).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call(
            app,
            Method::POST,
            &uri,
            AWAY,
            "",
            json!({"password": "somebody else's word"}),
        )
        .await;
        assert_eq!(st, StatusCode::GONE, "a link works once");
        for way in [Way::Swiftly, Way::Jellyfin, Way::Seerr, Way::Music] {
            assert!(lets_in(app, way, name, &new, HOME).await, "{way:?}: {name}");
            for pw in ["", "anything"] {
                assert!(
                    !lets_in(app, way, name, pw, ELSEWHERE).await,
                    "{way:?}: {name} with {pw:?}"
                );
            }
        }
        assert!(!music(app, &format!("u={name}&p={app_password}"), HOME).await);
        if name == "anna" {
            assert!(!music(app, &format!("u=anna&p={}", w.app_password), HOME).await);
        }
    }
}

fn notices(cfg: &Config) -> Vec<(String, String)> {
    let c = db(cfg);
    let mut st = c
        .prepare("SELECT u.name, n.args FROM notice n JOIN user u ON u.id = n.user_id WHERE n.event = 'password_needed' ORDER BY u.name")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_update_tells_the_administrators_once_and_leaves_everybody_else_alone() {
    let w = world().await;
    let root = jellyfin(&w.app.router, "alice", ADMIN_PW, HOME)
        .await
        .unwrap();
    let (st, v) = call(
        &w.app.router,
        Method::GET,
        "/swiftly/v1/me/notices",
        HOME,
        &root,
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let n = &v["notices"][0];
    assert_eq!(
        (&n["event"], &n["args"]),
        (
            &json!("password_needed"),
            &json!({"count": 2, "names": "anna, vera"})
        ),
        "{v}"
    );
    let people = "SELECT group_concat(name || ':' || auth_provider, ' ') FROM (SELECT * FROM user ORDER BY name)";
    let who =
        |c: &rusqlite::Connection| c.query_row(people, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(
        who(&db(&w.cfg)),
        "alice:local anna:moved kim:local vera:moved"
    );
    assert_eq!(notices(&w.cfg).len(), 2, "alice and vera");
    // A second start, and the same step again (a database that comes back from a copy).
    w.app.close();
    drop(w.app);
    start(&w.cfg).close();
    assert_eq!(notices(&w.cfg).len(), 2);
    db(&w.cfg)
        .execute_batch("PRAGMA user_version = 53;")
        .unwrap();
    let app = start(&w.cfg);
    assert_eq!(notices(&w.cfg).len(), 2);
    assert_eq!(
        who(&db(&w.cfg)),
        "alice:local anna:moved kim:local vera:moved"
    );
    assert!(
        jellyfin(&app.router, "alice", ADMIN_PW, HOME)
            .await
            .is_some()
    );
}

/// The one administrator moved here without a password: the command line lets them back in, and setup
/// does not open for a stranger meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn without_any_password_of_an_administrator_the_command_line_is_the_way_back() {
    let w = world().await;
    w.app.close();
    drop(w.app);
    db(&w.cfg).execute("DELETE FROM device", []).unwrap();
    db(&w.cfg)
        .execute_batch(
            "UPDATE user SET password_hash = NULL, auth_provider = 'moved' WHERE name = 'alice';",
        )
        .unwrap();
    let app = start(&w.cfg);
    assert!(jellyfin(&app.router, "alice", "", HOME).await.is_none());
    assert!(
        jellyfin(&app.router, "alice", ADMIN_PW, HOME)
            .await
            .is_none()
    );
    let (_, info) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/server",
        HOME,
        "",
        Value::Null,
    )
    .await;
    assert_ne!(info["setupRequired"], true, "{info}");
    app.close();
    drop(app);
    let new = cli::reset_password(&w.cfg, "alice", None).unwrap();
    let app = start(&w.cfg);
    let root = jellyfin(&app.router, "alice", &new, HOME).await.unwrap();
    let (_, v) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/me/notices",
        HOME,
        &root,
        Value::Null,
    )
    .await;
    assert_eq!(v["notices"][0]["event"], "password_needed", "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_made_without_a_password_opens_only_at_home_with_an_empty_field() {
    let w = world().await;
    let app = &w.app.router;
    for way in [Way::Swiftly, Way::Jellyfin, Way::Seerr] {
        assert!(lets_in(app, way, "kim", "", HOME).await, "{way:?}");
        assert!(!lets_in(app, way, "kim", "", AWAY).await, "{way:?}");
        for peer in [HOME, AWAY] {
            assert!(
                !lets_in(app, way, "kim", "anything", peer).await,
                "{way:?}: a wrong password from {peer:?}"
            );
        }
    }
    // Music apps always ask for a password: an app password is their way in (below).
    assert!(!lets_in(app, Way::Music, "kim", "anything", HOME).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_app_password_opens_an_account_without_a_password_from_outside() {
    let w = world().await;
    let app = &w.app.router;
    let secret = new_app_password(app, "kim").await;
    for c in [format!("u=kim&p={secret}"), format!("apiKey={secret}")] {
        assert!(music(app, &c, HOME).await);
        assert!(!music(app, &c, AWAY).await, "an app password from outside");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_code_opens_an_account_without_a_password_from_outside() {
    let w = world().await;
    let app = &w.app.router;
    let kim = jellyfin(app, "kim", "", HOME).await.unwrap();
    assert!(quick_connect(app, &kim, HOME).await);
    assert!(!quick_connect(app, &kim, AWAY).await, "a code from outside");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_never_goes_without_a_password() {
    let w = world().await;
    let app = &w.app.router;
    let root = jellyfin(app, "alice", ADMIN_PW, HOME).await.unwrap();
    let (_, all) = call(app, Method::GET, "/Users", HOME, &root, Value::Null).await;
    let kim = all
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["Name"] == "kim")
        .unwrap()
        .clone();
    let id = kim["Id"].as_str().unwrap();
    // Not made one afterwards, over neither interface.
    let mut policy = kim["Policy"].clone();
    policy["IsAdministrator"] = json!(true);
    let (st, _) = call(
        app,
        Method::POST,
        &format!("/Users/{id}/Policy"),
        HOME,
        &root,
        policy.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let _ = call(
        app,
        Method::PATCH,
        &format!("/swiftly/v1/admin/users/{id}"),
        HOME,
        &root,
        json!({"isAdmin": true, "isAdministrator": true}),
    )
    .await;
    let (_, now) = call(
        app,
        Method::GET,
        &format!("/Users/{id}"),
        HOME,
        &root,
        Value::Null,
    )
    .await;
    assert_eq!(now["Policy"]["IsAdministrator"], false, "{now}");
    // An administrator does not lose the password either.
    let (st, _) = call(
        app,
        Method::POST,
        &format!("/Users/{id}/Password"),
        HOME,
        &root,
        json!({"NewPw": "kims own word"}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        app,
        Method::POST,
        &format!("/Users/{id}/Policy"),
        HOME,
        &root,
        policy,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        app,
        Method::POST,
        &format!("/Users/{id}/Password"),
        HOME,
        &root,
        json!({"ResetPassword": true}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // One a database holds all the same is shut (kim, with the password taken out by hand).
    db(&w.cfg)
        .execute(
            "UPDATE user SET password_hash = NULL WHERE name = 'kim'",
            [],
        )
        .unwrap();
    for pw in ["", "anything"] {
        assert!(
            !lets_in(app, Way::Jellyfin, "kim", pw, HOME).await,
            "{pw:?}"
        );
    }
}

/// "Person einladen" makes an account without a password and a link. Until the link set one, nobody is in.
#[tokio::test(flavor = "multi_thread")]
async fn an_invited_person_is_shut_out_until_the_link_sets_the_password() {
    let (_tmp, _cfg, app, root) = install(&[]).await;
    let app = &app.router;
    let ida = make(app, &root, "ida").await;
    // Whoever slipped in before the link was made goes with it.
    let early = jellyfin(app, "ida", "", HOME).await.unwrap();
    let app_password = new_app_password(app, "ida").await;
    let link = invite(app, &root, &ida).await;
    for way in [Way::Swiftly, Way::Jellyfin, Way::Seerr, Way::Music] {
        for pw in ["", "anything"] {
            assert!(
                !lets_in(app, way, "ida", pw, ELSEWHERE).await,
                "{way:?} with {pw:?}"
            );
        }
    }
    let (st, _) = call(app, Method::GET, "/Users/Me", HOME, &early, Value::Null).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!music(app, &format!("u=ida&p={app_password}"), HOME).await);
    // The page tells "Eingeladen" and the button for a new link by this.
    let uri = "/swiftly/v1/admin/users";
    let (_, all) = call(app, Method::GET, uri, HOME, &root, Value::Null).await;
    let all = all.as_array().or_else(|| all["users"].as_array()).unwrap();
    let p = all.iter().find(|u| u["name"] == "ida").unwrap();
    assert_eq!(p["passwordMissing"], true, "{p}");
    assert_eq!(claim(app, &link, "idas own word").await, StatusCode::OK);
    assert!(lets_in(app, Way::Jellyfin, "ida", "idas own word", HOME).await);
    assert!(!lets_in(app, Way::Jellyfin, "ida", "", HOME).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_leaves_the_password_somebody_has_alone_until_it_is_used() {
    let (_tmp, _cfg, app, root) = install(&[]).await;
    let app = &app.router;
    let ida = make(app, &root, "ida").await;
    let set = |pw: &'static str| {
        let uri = format!("/swiftly/v1/admin/users/{ida}/password");
        let root = root.clone();
        async move {
            call(
                app,
                Method::POST,
                &uri,
                HOME,
                &root,
                json!({"password": pw}),
            )
            .await
            .0
        }
    };
    assert_eq!(set("idas first word").await, StatusCode::NO_CONTENT);
    let session = jellyfin(app, "ida", "idas first word", HOME).await.unwrap();
    let link = invite(app, &root, &ida).await;
    assert!(lets_in(app, Way::Swiftly, "ida", "idas first word", HOME).await);
    let (st, _) = call(app, Method::GET, "/Users/Me", HOME, &session, Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    // The password is taken away while the link is out: it is the only way in now.
    let uri = format!("/Users/{ida}/Password");
    let body = json!({"ResetPassword": true});
    let (st, _) = call(app, Method::POST, &uri, HOME, &root, body).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!lets_in(app, Way::Swiftly, "ida", "", HOME).await);
    assert_eq!(claim(app, &link, "idas second word").await, StatusCode::OK);
    assert!(lets_in(app, Way::Swiftly, "ida", "idas second word", HOME).await);
}

/// The update closes who has an open link and no password. A link that ran out says nothing for sure, and
/// who was made without a password on purpose has none.
#[tokio::test(flavor = "multi_thread")]
async fn the_update_closes_invited_people_with_an_open_link() {
    let (_tmp, cfg, app, _) = install(&["ida", "ole", "kim"]).await;
    let early = jellyfin(&app.router, "ida", "", HOME).await.unwrap();
    app.close();
    drop(app);
    db(&cfg)
        .execute_batch(
            "INSERT INTO invite(id, user_id, token_hash, created_at, expires_at)
                 SELECT randomblob(16), id, 'hash of ' || name, 1,
                        CASE name WHEN 'ida' THEN (unixepoch() + 86400) * 1000 ELSE 2 END
                 FROM user WHERE name IN ('ida', 'ole');
             PRAGMA user_version = 53;",
        )
        .unwrap();
    let app = start(&cfg);
    assert!(!lets_in(&app.router, Way::Swiftly, "ida", "", HOME).await);
    let (st, _) = call(
        &app.router,
        Method::GET,
        "/Users/Me",
        HOME,
        &early,
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    for name in ["ole", "kim"] {
        assert!(
            lets_in(&app.router, Way::Swiftly, name, "", HOME).await,
            "{name}"
        );
    }
    assert!(notices(&cfg).is_empty(), "she has her link");
}

/// A sign-in made at home does not carry an account without a password out of the house, and it is still
/// there when it comes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_an_account_without_a_password_works_at_home_only() {
    let (_tmp, _cfg, app, _) = install(&["kim"]).await;
    let app = &app.router;
    let kim = jellyfin(app, "kim", "", HOME).await.unwrap();
    for (peer, want) in [
        (HOME, StatusCode::OK),
        (AWAY, StatusCode::FORBIDDEN),
        (HOME, StatusCode::OK),
    ] {
        for uri in [
            "/Users/Me",
            "/Items?limit=1",
            "/swiftly/v1/me",
            "/swiftly/v1/home",
        ] {
            let (st, _) = call(app, Method::GET, uri, peer, &kim, Value::Null).await;
            assert_eq!(st, want, "{uri} from {peer:?}");
        }
    }
    let alice = jellyfin(app, "alice", ADMIN_PW, HOME).await.unwrap();
    let (st, _) = call(
        app,
        Method::GET,
        "/swiftly/v1/me",
        AWAY,
        &alice,
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "with a password outside is fine");
}

/// An administrator without a password, as an old database may hold one, on a server that sees everybody
/// with the address of a container gateway: directly, or named by a trusted proxy that sees no more.
/// Nothing opens the account, but whoever is signed in already gives it a password once.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateways_address_never_opens_an_administrator_without_a_password() {
    // Ten tries a minute are all one address has, so three of them.
    const GATEWAY: [u8; 4] = [172, 18, 0, 1];
    const LATER: [u8; 4] = [172, 20, 0, 1];
    let (_tmp, cfg, app, root) = install(&["vera"]).await;
    let token = jellyfin(&app.router, "vera", "", HOME).await.unwrap();
    let (_, me) = call(
        &app.router,
        Method::GET,
        "/Users/Me",
        HOME,
        &token,
        Value::Null,
    )
    .await;
    let id = me["Id"].as_str().unwrap().to_owned();
    let uri = format!("/Users/{id}/EasyPassword");
    let pin = json!({"NewPw": "4711"});
    let (st, _) = call(&app.router, Method::POST, &uri, HOME, &root, pin).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    app.close();
    drop(app);
    db(&cfg)
        .execute_batch("UPDATE user SET policy = json_set(policy, '$.is_administrator', json('true')) WHERE name = 'vera';")
        .unwrap();
    let app = start(&cfg);
    let behind_proxy = |named: &'static str| {
        let name = move |mut r: Request<Body>| async move {
            r.headers_mut()
                .insert("x-forwarded-for", named.parse().unwrap());
            r
        };
        app.router
            .clone()
            .layer(axum::middleware::map_request(name))
    };
    // Behind the proxy nobody sees a list with the address of a gateway, so somebody at home looks too.
    for (router, peer, lists) in [
        (&app.router, GATEWAY, true),
        (&behind_proxy("172.19.0.1"), [127, 0, 0, 1], false),
        (&behind_proxy("192.168.1.20"), [127, 0, 0, 1], true),
    ] {
        for way in [Way::Swiftly, Way::Jellyfin, Way::Seerr, Way::Music] {
            for pw in ["", "4711"] {
                let got_in = lets_in(router, way, "vera", pw, peer).await;
                assert!(!got_in, "{way:?} {pw:?} from {peer:?}");
            }
        }
        assert!(!quick_connect(router, &token, peer).await, "{peer:?}");
        // The lists never say that the account has no password.
        let (_, v) = call(router, Method::GET, "/Users/Public", peer, "", Value::Null).await;
        assert_eq!(!v.as_array().unwrap().is_empty(), lists, "{v}");
        for u in v.as_array().unwrap().iter().filter(|u| u["Name"] == "vera") {
            assert_eq!(u["HasPassword"], true, "{u}");
        }
        let uri = "/swiftly/v1/auth/users";
        let (_, v) = call(router, Method::GET, uri, peer, "", Value::Null).await;
        assert_eq!(!v.as_array().unwrap().is_empty(), lists, "{v}");
        for u in v.as_array().unwrap().iter().filter(|u| u["name"] == "vera") {
            assert_eq!(u["hasPassword"], true, "{u}");
        }
    }
    let uri = format!("/Users/{id}/Password");
    let new = json!({"CurrentPw": "", "NewPw": "her own long word"});
    let (st, _) = call(&app.router, Method::POST, &uri, HOME, &token, new).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(
        lets_in(
            &app.router,
            Way::Jellyfin,
            "vera",
            "her own long word",
            LATER
        )
        .await
    );
    let again = json!({"CurrentPw": "", "NewPw": "another long word"});
    let (st, _) = call(&app.router, Method::POST, &uri, HOME, &token, again).await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "once, then the old one is needed"
    );
}
