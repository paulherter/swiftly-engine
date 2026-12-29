//! Issues ("Problem melden"): the rights matrix of Seerr's issue routes (creator, viewer,
//! manager, nobody) checked in the service, the events and the input rules.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::issues::{IssueChange, IssueStatus, IssueType};
use engine_domain::requests::{
    DiscoverCard, RequestKind, RequestPerm, RequestRights, SeasonInfo, TitleDetail,
};
use engine_domain::{
    EngineError, Event, EventSink, Id, NewUser, Policy, UserRepo, requests::ArrService,
};
use engine_requests::arr::{ArrApi, ArrConnector, ArrError};
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, IssueQuery, NewIssue, Requests, RequestsConfig};

#[derive(Default)]
struct Sink(Mutex<Vec<Event>>);
impl EventSink for Sink {
    fn emit(&self, e: Event) {
        self.0.lock().unwrap().push(e);
    }
}

struct NoArr;
impl ArrConnector for NoArr {
    fn connect(&self, _: &ArrService, _: &str) -> Result<Box<dyn ArrApi>, ArrError> {
        Err(ArrError::Invalid("no arr in this test".into()))
    }
}

struct Tmdb;
impl DiscoverSource for Tmdb {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            Ok(TitleDetail {
                card: DiscoverCard {
                    kind,
                    tmdb_id: id,
                    title: format!("Title {id}"),
                    year: Some(1999),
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
                seasons: vec![SeasonInfo {
                    number: 1,
                    episodes: 2,
                    total: 2,
                    air_date: None,
                }],
            })
        })
    }
}

struct Rig {
    svc: Requests,
    sink: Arc<Sink>,
    admin: Actor,
    store: Store,
}

fn rig() -> Rig {
    let store = Store::new();
    let sink = Arc::new(Sink::default());
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::clone(&sink) as Arc<dyn EventSink>,
        clock: Arc::new(|| 1_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(NoArr),
        discover: Some(Arc::new(Tmdb)),
    })
    .with_issues(Arc::new(store.clone()))
    .with_ratings(Arc::new(store.clone()));
    Rig {
        svc,
        sink,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
        store,
    }
}

/// A real user with exactly `perm` as request/issue rights.
fn user(r: &Rig, name: &str, perm: RequestPerm) -> Actor {
    let u = UserRepo::create(
        &r.store,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let rights = RequestRights {
        perm,
        ..RequestRights::default()
    };
    r.svc.set_rights(&r.admin, Some(u.id), &rights).unwrap();
    Actor {
        id: u.id,
        admin: false,
    }
}

fn report(kind: RequestKind, msg: &str) -> NewIssue {
    NewIssue {
        kind,
        tmdb_id: 603,
        issue_type: IssueType::Subtitles,
        season: 0,
        episode: 0,
        message: msg.into(),
        on_behalf: None,
    }
}

const BASE: RequestPerm = RequestPerm::REQUEST_ALL;

#[tokio::test]
async fn the_creator_works_on_their_own_issues_only() {
    let r = rig();
    let ann = user(&r, "ann", BASE | RequestPerm::CREATE_ISSUES);
    let bob = user(&r, "bob", BASE | RequestPerm::CREATE_ISSUES);
    let v = r
        .svc
        .create_issue(&ann, report(RequestKind::Movie, "no subtitles"))
        .await
        .unwrap();
    assert_eq!(v.issue.title, "Title 603");
    assert_eq!(v.issue.status, IssueStatus::Open);
    assert_eq!(v.comments.len(), 1);
    let id = v.issue.id;
    // Somebody else's issue does not exist for bob.
    assert_eq!(r.svc.issue(&bob, id).unwrap_err(), EngineError::NotFound);
    assert!(
        r.svc
            .list_issues(&bob, &IssueQuery::default(), 0, 10)
            .unwrap()
            .0
            .is_empty()
    );
    assert_eq!(
        r.svc
            .list_issues(
                &bob,
                &IssueQuery {
                    created_by: Some(ann.id),
                    ..IssueQuery::default()
                },
                0,
                10
            )
            .unwrap_err(),
        EngineError::Forbidden,
        "asking for another reporter is refused, as in Seerr"
    );
    assert_eq!(
        r.svc.comment_issue(&bob, id, "me too").unwrap_err(),
        EngineError::NotFound
    );
    assert_eq!(
        r.svc.delete_issue(&bob, id).unwrap_err(),
        EngineError::NotFound
    );
    // Ann comments, resolves, reopens.
    assert_eq!(
        r.svc
            .comment_issue(&ann, id, "still bad")
            .unwrap()
            .comments
            .len(),
        2
    );
    assert_eq!(
        r.svc
            .set_issue_status(&ann, id, IssueStatus::Resolved)
            .unwrap()
            .issue
            .status,
        IssueStatus::Resolved
    );
    r.svc.set_issue_status(&ann, id, IssueStatus::Open).unwrap();
    // The counts only cover what she may see.
    assert_eq!(r.svc.issue_counts(&ann).unwrap().total, 1);
    assert_eq!(r.svc.issue_counts(&bob).unwrap().total, 0);
    // A single message can be withdrawn; a conversation needs a manager.
    let v2 = r
        .svc
        .create_issue(&ann, report(RequestKind::Movie, "second"))
        .await
        .unwrap();
    r.svc.delete_issue(&ann, v2.issue.id).unwrap();
    assert_eq!(
        r.svc.delete_issue(&ann, id).unwrap_err(),
        EngineError::Forbidden
    );
}

#[tokio::test]
async fn a_viewer_reads_everything_and_changes_nothing() {
    let r = rig();
    let ann = user(&r, "ann", BASE | RequestPerm::CREATE_ISSUES);
    let vera = user(&r, "vera", BASE | RequestPerm::VIEW_ISSUES);
    let id = r
        .svc
        .create_issue(&ann, report(RequestKind::Movie, "audio out of sync"))
        .await
        .unwrap()
        .issue
        .id;
    assert_eq!(r.svc.issue(&vera, id).unwrap().comments.len(), 1);
    assert_eq!(
        r.svc
            .list_issues(&vera, &IssueQuery::default(), 0, 10)
            .unwrap()
            .1,
        1
    );
    assert_eq!(r.svc.issue_counts(&vera).unwrap().total, 1);
    assert_eq!(
        r.svc
            .create_issue(&vera, report(RequestKind::Movie, "x"))
            .await
            .unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc.comment_issue(&vera, id, "x").unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc
            .set_issue_status(&vera, id, IssueStatus::Resolved)
            .unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc.delete_issue(&vera, id).unwrap_err(),
        EngineError::Forbidden
    );
    let c = r.svc.issue(&vera, id).unwrap().comments[0].id;
    assert_eq!(
        r.svc.edit_issue_comment(&vera, c, "x").unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc.delete_issue_comment(&vera, c).unwrap_err(),
        EngineError::Forbidden
    );
}

#[tokio::test]
async fn a_manager_may_everything_and_a_user_without_issue_rights_nothing() {
    let r = rig();
    let ann = user(&r, "ann", BASE | RequestPerm::CREATE_ISSUES);
    let max = user(&r, "max", BASE | RequestPerm::MANAGE_ISSUES);
    let none = user(&r, "nina", BASE);
    let id = r
        .svc
        .create_issue(&ann, report(RequestKind::Movie, "broken picture"))
        .await
        .unwrap()
        .issue
        .id;
    let first = r.svc.issue(&max, id).unwrap().comments[0].id;
    // Comment on, resolve and reopen somebody else's issue.
    let v = r.svc.comment_issue(&max, id, "looking into it").unwrap();
    assert_eq!(v.comments.len(), 2);
    let own = v.comments[1].id;
    r.svc
        .set_issue_status(&max, id, IssueStatus::Resolved)
        .unwrap();
    assert_eq!(
        r.svc.issue(&max, id).unwrap().issue.modified_by,
        Some(max.id)
    );
    // A comment is edited by its author only, deleted by its author or a manager.
    assert_eq!(
        r.svc.edit_issue_comment(&max, first, "x").unwrap_err(),
        EngineError::Forbidden
    );
    r.svc.edit_issue_comment(&max, own, "fixed").unwrap();
    r.svc.delete_issue_comment(&max, first).unwrap();
    // On behalf of somebody: managers only.
    let mut on = report(RequestKind::Movie, "for ann");
    on.on_behalf = Some(ann.id);
    let v = r.svc.create_issue(&max, on.clone()).await.unwrap();
    assert_eq!(v.issue.user_id, ann.id);
    // A user naming somebody else (not herself) is refused.
    let mut other = on;
    other.on_behalf = Some(max.id);
    assert_eq!(
        r.svc.create_issue(&ann, other).await.unwrap_err(),
        EngineError::Forbidden
    );
    let mut ghost = report(RequestKind::Movie, "for nobody");
    ghost.on_behalf = Some(Id::from_bytes([9; 16]));
    assert_eq!(
        r.svc.create_issue(&max, ghost).await.unwrap_err(),
        EngineError::NotFound
    );
    // A conversation is deleted by a manager.
    r.svc.delete_issue(&max, id).unwrap();
    assert_eq!(r.svc.issue(&max, id).unwrap_err(), EngineError::NotFound);
    // Nobody with no issue right at all is let in.
    assert_eq!(
        r.svc
            .create_issue(&none, report(RequestKind::Movie, "x"))
            .await
            .unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc
            .list_issues(&none, &IssueQuery::default(), 0, 10)
            .unwrap_err(),
        EngineError::Forbidden
    );
    assert_eq!(
        r.svc.issue_counts(&none).unwrap_err(),
        EngineError::Forbidden
    );
    // An admin may do all of it.
    assert!(
        r.svc
            .create_issue(&r.admin, report(RequestKind::Tv, "admin"))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn every_change_is_announced_once_and_the_input_is_checked() {
    let r = rig();
    let ann = user(&r, "ann", BASE | RequestPerm::CREATE_ISSUES);
    let id = r
        .svc
        .create_issue(&ann, report(RequestKind::Movie, "x"))
        .await
        .unwrap()
        .issue
        .id;
    r.svc.comment_issue(&ann, id, "more").unwrap();
    r.svc
        .set_issue_status(&ann, id, IssueStatus::Resolved)
        .unwrap();
    // The same status again changes nothing and tells nobody.
    r.svc
        .set_issue_status(&ann, id, IssueStatus::Resolved)
        .unwrap();
    r.svc.set_issue_status(&ann, id, IssueStatus::Open).unwrap();
    let seen: Vec<IssueChange> = r
        .sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::IssueChanged { change, issue, .. } if *issue == id => Some(*change),
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        [
            IssueChange::Created,
            IssueChange::Comment,
            IssueChange::Resolved,
            IssueChange::Reopened
        ]
    );
    // Input rules.
    assert!(matches!(
        r.svc
            .create_issue(&ann, report(RequestKind::Movie, "   "))
            .await,
        Err(EngineError::Invalid { .. })
    ));
    let mut movie_season = report(RequestKind::Movie, "x");
    movie_season.season = 1;
    assert!(matches!(
        r.svc.create_issue(&ann, movie_season).await,
        Err(EngineError::Invalid { .. })
    ));
    let mut show = report(RequestKind::Tv, "episode 2 is cut");
    show.season = 1;
    show.episode = 2;
    let v = r.svc.create_issue(&ann, show).await.unwrap();
    assert_eq!((v.issue.season, v.issue.episode), (1, 2));
    let mut orphan_episode = report(RequestKind::Tv, "x");
    orphan_episode.episode = 2;
    assert!(matches!(
        r.svc.create_issue(&ann, orphan_episode).await,
        Err(EngineError::Invalid { .. })
    ));
    assert!(matches!(
        r.svc.comment_issue(&ann, id, &"y".repeat(5000)),
        Err(EngineError::Invalid { .. })
    ));
}

// The age limit came after the report: the title is gone from the list, the counts and by its number, for viewers too.
// Managers see all, and without the limit everything is back.
#[tokio::test]
async fn an_age_limit_hides_issues_of_titles_above_it() {
    use engine_domain::requests::TitleRatingRepo;
    let r = rig();
    let kid = user(&r, "kid", BASE | RequestPerm::CREATE_ISSUES);
    let boss = user(&r, "boss", BASE | RequestPerm::MANAGE_ISSUES);
    let mut ids = Vec::new();
    for tmdb_id in [603, 604] {
        let n = NewIssue {
            tmdb_id,
            ..report(RequestKind::Movie, "no sound")
        };
        ids.push(r.svc.create_issue(&kid, n).await.unwrap());
    }
    TitleRatingRepo::set_rating(&r.store, RequestKind::Movie, 603, "18").unwrap();
    TitleRatingRepo::set_rating(&r.store, RequestKind::Movie, 604, "0").unwrap();
    let limit = |a: &Actor, age: Option<&str>| {
        let p = Policy {
            parental_rating: age.map(Into::into),
            ..Policy::default()
        };
        UserRepo::set_policy(&r.store, a.id, p).unwrap();
    };
    let seen = |a: &Actor| {
        let (rows, total) = r.svc.list_issues(a, &IssueQuery::default(), 0, 10).unwrap();
        let c = r.svc.issue_counts(a).unwrap();
        assert_eq!(
            (c.total, c.subtitles, c.open),
            (total as u32, c.total, c.total)
        );
        let mut t: Vec<i64> = rows.iter().map(|i| i.tmdb_id).collect();
        t.sort_unstable();
        t
    };
    assert_eq!(seen(&kid), [603, 604]);
    limit(&kid, Some("6"));
    limit(&boss, Some("6"));
    assert_eq!(seen(&kid), [604]);
    assert_eq!(seen(&boss), [603, 604]);
    let hidden = &ids[0];
    assert_eq!(
        r.svc.issue(&kid, hidden.issue.id).unwrap_err(),
        EngineError::NotFound
    );
    assert_eq!(
        r.svc
            .issue_comment(&kid, hidden.comments[0].id)
            .unwrap_err(),
        EngineError::NotFound
    );
    // A new report does not tell the title either.
    assert_eq!(
        r.svc
            .create_issue(&kid, report(RequestKind::Movie, "again"))
            .await
            .unwrap_err(),
        EngineError::NotFound
    );
    limit(&kid, None);
    assert_eq!(seen(&kid), [603, 604]);
}
