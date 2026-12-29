//! The rules of `ArtistFollowRepo`, run against the fake and (through the shim) against
//! `engine-db`: following twice keeps the first day, the list is per person and newest first,
//! unfollowing what is not followed is fine, and a person's follows go with the person.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::follow::ArtistFollowRepo;
use engine_domain::{Id, NewUser, Policy, UserRepo};
use engine_testkit::FakeRepos;

fn user(r: &FakeRepos, name: &str) -> Id {
    UserRepo::create(
        r,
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

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

#[test]
fn follows_are_per_person_newest_first_and_follow_once() {
    let r = FakeRepos::new();
    let (ann, bob) = (user(&r, "ann"), user(&r, "bob"));
    assert!(r.followed(ann).unwrap().is_empty());
    r.follow(ann, id(10), 100).unwrap();
    r.follow(ann, id(11), 200).unwrap();
    // A second follow keeps the first day.
    r.follow(ann, id(10), 900).unwrap();
    assert_eq!(r.followed(ann).unwrap(), vec![(id(11), 200), (id(10), 100)]);
    r.follow(bob, id(10), 300).unwrap();
    assert!(r.followed(bob).unwrap().iter().all(|(a, _)| *a == id(10)));
    assert_eq!(r.followers(id(10)).unwrap().len(), 2);
    assert_eq!(r.followers(id(11)).unwrap(), vec![ann]);
    assert!(r.followers(id(12)).unwrap().is_empty());

    r.unfollow(ann, id(10)).unwrap();
    r.unfollow(ann, id(10)).unwrap(); // again: no error
    r.unfollow(ann, id(99)).unwrap(); // never followed: no error
    assert_eq!(r.followed(ann).unwrap(), vec![(id(11), 200)]);
    assert_eq!(r.followers(id(10)).unwrap(), vec![bob]);

    // Deleting a person takes their follows along; the others stay.
    UserRepo::delete(&r, ann).unwrap();
    assert!(r.followers(id(11)).unwrap().is_empty());
    assert_eq!(r.followers(id(10)).unwrap(), vec![bob]);
}
