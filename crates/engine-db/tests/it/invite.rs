//! IMP-4: the invite table against the real SQLite store.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::{Id, Invite, InviteRepo, NewUser, Policy, UserRepo};

fn user(s: &Store, name: &str) -> Id {
    UserRepo::create(
        s,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
    .id
}

fn inv(n: u8, user: Id, expires: i64) -> Invite {
    Invite {
        id: Id::from_bytes([n; 16]),
        user_id: user,
        token_hash: format!("hash-{n}"),
        created_at: 10,
        expires_at: expires,
        claimed_at: None,
    }
}

#[test]
fn claim_is_single_use_and_stops_at_expiry() {
    let s = Store::new();
    let u = user(&s, "ann");
    s.create_invite(inv(1, u, 100)).unwrap();
    assert!(
        !s.claim_invite(Id::from_bytes([1; 16]), 100).unwrap(),
        "expired at the end instant"
    );
    assert!(s.claim_invite(Id::from_bytes([1; 16]), 99).unwrap());
    assert!(
        !s.claim_invite(Id::from_bytes([1; 16]), 50).unwrap(),
        "second use"
    );
    assert_eq!(
        s.invite_by_hash("hash-1").unwrap().unwrap().claimed_at,
        Some(99)
    );
    assert!(s.invite_by_hash("nope").unwrap().is_none());
}

#[test]
fn unclaimed_people_are_listed_until_they_claim_and_a_new_link_replaces_the_old() {
    let s = Store::new();
    let (a, b) = (user(&s, "ann"), user(&s, "ben"));
    assert!(
        s.unclaimed_users().unwrap().is_empty(),
        "no invite, no hiding"
    );
    s.create_invite(inv(1, a, 100)).unwrap();
    s.create_invite(inv(2, b, 100)).unwrap();
    s.create_invite(inv(3, a, 200)).unwrap();
    assert!(
        s.invite_by_hash("hash-1").unwrap().is_none(),
        "older unused link is gone"
    );
    let mut un = s.unclaimed_users().unwrap();
    un.sort();
    let mut want = vec![a, b];
    want.sort();
    assert_eq!(un, want);
    assert!(s.claim_invite(Id::from_bytes([3; 16]), 20).unwrap());
    assert_eq!(s.unclaimed_users().unwrap(), vec![b]);
    // A later link for a claimed person does not hide them again.
    s.create_invite(inv(4, a, 300)).unwrap();
    assert_eq!(s.unclaimed_users().unwrap(), vec![b]);
}

#[test]
fn a_closed_link_is_used_up_and_the_person_is_listed_again() {
    let s = Store::new();
    let (a, b) = (user(&s, "ann"), user(&s, "ben"));
    s.create_invite(inv(1, a, 100)).unwrap();
    s.create_invite(inv(2, b, 100)).unwrap();
    s.close_invites(a, 50).unwrap();
    assert!(!s.claim_invite(Id::from_bytes([1; 16]), 60).unwrap());
    assert_eq!(s.unclaimed_users().unwrap(), vec![b]);
    assert!(s.claim_invite(Id::from_bytes([2; 16]), 60).unwrap());
}
