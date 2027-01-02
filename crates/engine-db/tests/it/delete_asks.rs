//! Who asked for a title to be deleted (migration 0063).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::delete_asks::{
    DeleteAsk, DeleteAskRepo, DeleteAskState, DeleteAsker, DeleteDecision,
};
use engine_domain::requests::RequestKind;
use engine_domain::{Id, NewUser, Policy, UserRepo};

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

fn user(s: &Store, name: &str) -> Id {
    let new = NewUser {
        name: name.into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    UserRepo::create(s, new).unwrap().id
}

fn entry(n: u8, item: u8, who: Id, seasons: &[u32]) -> DeleteAsk {
    DeleteAsk {
        id: id(n),
        item_id: id(item),
        kind: RequestKind::Tv.into(),
        tmdb_id: Some(5),
        title: "Show".into(),
        artist: None,
        year: Some(2001),
        state: DeleteAskState::Open,
        answer: None,
        decided_by: None,
        created_at: i64::from(n),
        updated_at: i64::from(n),
        people: vec![DeleteAsker {
            user_id: who,
            item_id: id(item),
            seasons: seasons.to_vec(),
            reason: Some("old".into()),
            at: i64::from(n),
        }],
    }
}

#[test]
fn a_title_has_one_open_entry_however_many_copies_and_people() {
    let s = Store::new();
    let (ann, bob) = (user(&s, "ann"), user(&s, "bob"));
    let first = entry(1, 50, ann, &[1]);
    assert_eq!(s.ask(&first, &[id(50)]).unwrap(), (first.clone(), true));
    // The other copy of the same title.
    let (both, new) = s.ask(&entry(2, 51, bob, &[2]), &[id(51), id(50)]).unwrap();
    assert_eq!((both.id, new, both.seasons()), (id(1), false, vec![1, 2]));
    let none = s.of_title(&[id(50)], id(9)).unwrap();
    assert_eq!(none, None);
    assert_eq!(s.of_title(&[id(50)], bob).unwrap().unwrap().id, id(1));
    assert_eq!(DeleteAskRepo::list(&s, None, Some(ann)).unwrap().len(), 1);

    let no = DeleteDecision {
        state: DeleteAskState::Declined,
        answer: Some("no".into()),
        by: id(60),
        at: 9,
    };
    assert!(s.decide(id(1), &no).unwrap());
    assert!(!s.decide(id(1), &no).unwrap(), "only once");
    assert!(!s.withdraw(id(1), ann, 10).unwrap(), "too late");
    let (again, new) = s.ask(&entry(3, 50, ann, &[]), &[id(50)]).unwrap();
    assert_eq!((again.id, new), (id(3), true));
    let open = DeleteAskRepo::list(&s, Some(DeleteAskState::Open), None).unwrap();
    assert_eq!(open.len(), 1);
}

#[test]
fn an_account_that_goes_takes_its_wish_along() {
    let s = Store::new();
    let (ann, bob) = (user(&s, "ann"), user(&s, "bob"));
    s.ask(&entry(1, 50, ann, &[]), &[id(50)]).unwrap();
    s.ask(&entry(2, 50, bob, &[]), &[id(50)]).unwrap();
    let now = || DeleteAskRepo::get(&s, id(1)).unwrap();
    UserRepo::delete(&s, ann).unwrap();
    assert_eq!((now().state, now().people.len()), (DeleteAskState::Open, 1));
    UserRepo::delete(&s, bob).unwrap();
    assert_eq!(now().state, DeleteAskState::Withdrawn);
}
