//! The imported PBKDF2 hash works at the first login and is replaced by Argon2 right then.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use common::*;
use engine_auth::ClientAuth;
use engine_core::{Core, CoreConfig, LoginRequest, Repos};
use engine_domain::{Id, UserRepo};
use engine_import::{Options, run};
use swiftly_proto::auth::RedactedString;

fn req(user: &str, pw: &str) -> LoginRequest {
    LoginRequest {
        username: user.into(),
        password: Some(RedactedString::new(pw)),
        client: ClientAuth {
            client: "t".into(),
            device: "t".into(),
            device_id: "d1".into(),
            version: "1".into(),
            token: None,
        },
        ip: "192.168.1.5".into(),
        local: false,
    }
}

#[test]
fn first_login_verifies_the_jellyfin_hash_then_stores_argon2() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(
        &w.store,
        &jf.path,
        &Options {
            path_maps: vec![("/media".into(), "/data".into())],
            dry_run: false,
        },
    )
    .unwrap();
    let core = Core::new(
        Repos::from_one(w.store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([1; 16]),
            server_name: "t".into(),
            quick_connect_enabled: false,
        },
    );
    assert!(core.login(req("alice", "wrong")).is_err());
    let stored = UserRepo::by_name(&w.store, "alice")
        .unwrap()
        .unwrap()
        .password_hash
        .unwrap();
    assert_eq!(
        stored, HASH_VECTOR,
        "a failed login leaves the copied hash alone"
    );

    assert!(core.login(req("alice", HASH_PASSWORD)).is_ok());
    let stored = UserRepo::by_name(&w.store, "alice")
        .unwrap()
        .unwrap()
        .password_hash
        .unwrap();
    assert!(
        stored.starts_with("$argon2id$"),
        "rehashed on the first good login"
    );
    assert!(!stored.contains("PBKDF2"));

    assert!(core.login(req("alice", HASH_PASSWORD)).is_ok());
    assert!(core.login(req("alice", "wrong")).is_err());
}

fn core_for(w: &World) -> Core {
    Core::new(
        Repos::from_one(w.store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([1; 16]),
            server_name: "t".into(),
            quick_connect_enabled: false,
        },
    )
}

fn import(w: &World, jf: &Jf) {
    run(
        &w.store,
        &jf.path,
        &Options {
            path_maps: vec![("/media".into(), "/data".into())],
            dry_run: false,
        },
    )
    .unwrap();
}

const ENV_PASSWORD: &str = "from-the-env-file";

/// The NAS case: `SWIFTLY_ADMIN_USER` made the owner before the import, so the import found them
/// by name and used to keep the environment password; their usual Jellyfin login failed.
#[test]
fn import_gives_the_env_admin_their_own_password_back() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let core = core_for(&w);
    core.create_first_admin_from_env("alice", ENV_PASSWORD)
        .unwrap();
    // A restart or redeploy never makes the admin again, so it can not reset a password.
    assert!(
        core.create_first_admin_from_env("alice", "another-env-pw")
            .is_err()
    );
    import(&w, &jf);
    assert!(core.login(req("alice", HASH_PASSWORD)).is_ok());
    assert!(core.login(req("alice", ENV_PASSWORD)).is_err());
    // Done once: a second import leaves the (now rehashed) password alone.
    let before = UserRepo::by_name(&w.store, "alice")
        .unwrap()
        .unwrap()
        .password_hash;
    import(&w, &jf);
    let after = UserRepo::by_name(&w.store, "alice")
        .unwrap()
        .unwrap()
        .password_hash;
    assert_eq!(before, after);
}

/// A password the owner chose (setup page, wizard, settings) is theirs: the import never replaces it.
#[test]
fn import_keeps_a_password_the_admin_chose() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let core = core_for(&w);
    core.create_first_admin("alice", ENV_PASSWORD).unwrap();
    import(&w, &jf);
    assert!(core.login(req("alice", ENV_PASSWORD)).is_ok());
    assert!(core.login(req("alice", HASH_PASSWORD)).is_err());
}

/// Somebody signs in at home.
fn at_home(core: &Core, user: &str, pw: &str) -> bool {
    core.login(LoginRequest {
        local: true,
        ..req(user, pw)
    })
    .is_ok()
}

/// "kid" never had a password in the old server, "old" has one in a form nobody can check any more. Neither
/// is open to the household here: they wait for a first password, and a second run takes it from nobody.
#[test]
fn whoever_moves_without_a_password_is_closed_until_they_set_one() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let core = core_for(&w);
    import(&w, &jf);
    for name in ["kid", "old"] {
        for pw in ["", "anything"] {
            assert!(!at_home(&core, name, pw), "{name} got in with {pw:?}");
        }
    }
    let kid = UserRepo::by_name(&w.store, "kid").unwrap().unwrap();
    let hash = engine_auth::hash_password("kids first word").unwrap();
    UserRepo::set_password_hash(&w.store, kid.id, Some(hash)).unwrap();
    import(&w, &jf);
    assert!(at_home(&core, "kid", "kids first word"));
    assert!(!at_home(&core, "kid", ""));
}

/// The administrator of the setup has the name of somebody who is no administrator over there and whose
/// password does not come along: here nothing about them changes.
#[test]
fn the_administrator_of_the_setup_is_never_locked_out_by_a_namesake() {
    for from_env in [false, true] {
        let w = world();
        let dir = tempfile::tempdir().unwrap();
        let jf = jellyfin(dir.path());
        let core = core_for(&w);
        if from_env {
            core.create_first_admin_from_env("kid", ENV_PASSWORD)
                .unwrap();
        } else {
            core.create_first_admin("kid", ENV_PASSWORD).unwrap();
        }
        for _ in 0..2 {
            import(&w, &jf);
            assert!(core.login(req("kid", ENV_PASSWORD)).is_ok());
            assert!(!at_home(&core, "kid", ""));
            let kid = UserRepo::by_name(&w.store, "kid").unwrap().unwrap();
            assert!(kid.policy.is_administrator);
        }
    }
}
