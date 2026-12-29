//! Issues and comments (migration 0030), and the owner of a per-user notification target.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::issues::{Issue, IssueComment, IssueFilter, IssueRepo, IssueStatus, IssueType};
use engine_domain::requests::RequestKind;
use engine_domain::{
    EngineError, Id, NewUser, NotifyEvent, NotifyKind, NotifyRepo, NotifyTarget, Policy, UserRepo,
};

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

fn issue(n: u8, user: Id, ty: IssueType, at: i64) -> (Issue, IssueComment) {
    (
        Issue {
            id: id(n),
            user_id: user,
            kind: RequestKind::Tv,
            tmdb_id: 100 + i64::from(n),
            title: format!("Show {n}"),
            poster: None,
            issue_type: ty,
            status: IssueStatus::Open,
            season: 1,
            episode: 2,
            modified_by: None,
            created_at: at,
            updated_at: at,
        },
        IssueComment {
            id: id(n + 100),
            issue_id: id(n),
            user_id: user,
            message: "it is broken".into(),
            created_at: at,
            updated_at: at,
        },
    )
}

#[test]
fn issues_comments_status_filters_and_counts() {
    let s = Store::new();
    let (a, ac) = issue(1, id(50), IssueType::Video, 10);
    let (b, bc) = issue(2, id(51), IssueType::Subtitles, 20);
    IssueRepo::insert(&s, &a, &ac).unwrap();
    IssueRepo::insert(&s, &b, &bc).unwrap();
    assert_eq!(IssueRepo::get(&s, id(1)).unwrap(), a);
    assert_eq!(
        IssueRepo::get(&s, id(9)).unwrap_err(),
        EngineError::NotFound
    );
    let all = IssueRepo::list(&s, &IssueFilter::default()).unwrap();
    assert_eq!(
        all.iter().map(|i| i.id).collect::<Vec<_>>(),
        [id(2), id(1)],
        "newest first"
    );
    let mine = IssueRepo::list(
        &s,
        &IssueFilter {
            user: Some(id(50)),
            ..IssueFilter::default()
        },
    )
    .unwrap();
    assert_eq!(mine.len(), 1);
    // Comments move the issue up the "modified" order.
    let c2 = IssueComment {
        id: id(200),
        issue_id: id(1),
        user_id: id(51),
        message: "me too".into(),
        created_at: 99,
        updated_at: 99,
    };
    IssueRepo::add_comment(&s, &c2).unwrap();
    assert_eq!(IssueRepo::comments(&s, id(1)).unwrap().len(), 2);
    let by_mod = IssueRepo::list(
        &s,
        &IssueFilter {
            by_modified: true,
            ..IssueFilter::default()
        },
    )
    .unwrap();
    assert_eq!(by_mod[0].id, id(1));
    IssueRepo::edit_comment(&s, id(200), "fixed text", 120).unwrap();
    assert_eq!(
        IssueRepo::comment(&s, id(200)).unwrap().message,
        "fixed text"
    );
    // Status: true when it changed, false when it was that already.
    assert!(IssueRepo::set_status(&s, id(1), IssueStatus::Resolved, id(60), 130).unwrap());
    assert!(!IssueRepo::set_status(&s, id(1), IssueStatus::Resolved, id(60), 140).unwrap());
    assert_eq!(
        IssueRepo::set_status(&s, id(9), IssueStatus::Open, id(60), 1).unwrap_err(),
        EngineError::NotFound
    );
    let open = IssueRepo::list(
        &s,
        &IssueFilter {
            status: Some(IssueStatus::Open),
            ..IssueFilter::default()
        },
    )
    .unwrap();
    assert_eq!(open.len(), 1);
    let c = IssueRepo::counts(&s, None).unwrap();
    assert_eq!(
        (c.total, c.video, c.subtitles, c.open, c.resolved),
        (2, 1, 1, 1, 1)
    );
    assert_eq!(IssueRepo::counts(&s, Some(id(51))).unwrap().total, 1);
    // Deleting an issue takes its comments along.
    IssueRepo::delete(&s, id(1)).unwrap();
    assert!(IssueRepo::comments(&s, id(1)).unwrap().is_empty());
    IssueRepo::delete_comment(&s, id(102)).unwrap();
    assert_eq!(
        IssueRepo::delete_comment(&s, id(102)).unwrap_err(),
        EngineError::NotFound
    );
}

#[test]
fn a_per_user_target_has_its_owner_and_goes_with_the_user() {
    let s = Store::new();
    let u = UserRepo::create(
        &s,
        NewUser {
            name: "ann".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let t = |n: u8, owner: Option<Id>| NotifyTarget {
        id: id(n),
        name: format!("t{n}"),
        kind: NotifyKind::Webhook,
        user_id: owner,
        url_sealed: vec![1, 2, 3],
        url_hint: "https://hooks.example.com/…1234".into(),
        events: vec![NotifyEvent::RequestAvailable, NotifyEvent::IssueComment],
        enabled: true,
        language: "de".into(),
        poster_base: None,
        last_at: None,
        last_ok: None,
        last_message: None,
        created_at: i64::from(n),
    };
    NotifyRepo::insert(&s, &t(1, Some(u.id))).unwrap();
    NotifyRepo::insert(&s, &t(2, None)).unwrap();
    assert_eq!(
        NotifyRepo::get(&s, id(1)).unwrap().unwrap().user_id,
        Some(u.id)
    );
    assert_eq!(NotifyRepo::get(&s, id(2)).unwrap().unwrap().user_id, None);
    UserRepo::delete(&s, u.id).unwrap();
    let left = NotifyRepo::list(&s).unwrap();
    assert_eq!(
        left.len(),
        1,
        "the user's own target is gone, the server target stays"
    );
    assert_eq!(left[0].id, id(2));
}
