//! Who gets a notice row for which event. The owner, the managers for
//! `IssueCreated`, nobody else; texts are keys plus arguments.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::issues::{IssueChange, IssueType};
use engine_domain::notice::{Notice, NoticePref};
use engine_domain::requests::RequestState;
use engine_domain::{Event, Id, ItemKind, NotifyEvent};
use engine_notify::{
    IssueBrief, ItemBrief, Lookup, MusicBrief, NoticeFacts, Notices, NoticesConfig, RequestBrief,
    RequestExtra,
};
use engine_testkit::{FakeEventSink, FakeNotices};

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

const OWNER: u8 = 1;
const OTHER: u8 = 2;
const MANAGER: u8 = 3;
const ADMIN: u8 = 4;

#[derive(Default)]
struct World {
    requests: Mutex<HashMap<Id, (RequestState, Option<Id>)>>,
    music: Mutex<HashMap<Id, (RequestState, Option<Id>)>>,
    issue_actor: Mutex<Option<Id>>,
    /// Who manages requests (empty: nobody hears a pending request).
    request_managers: Mutex<Vec<Id>>,
    /// The owner does not decide about music requests.
    owner_only_asks: Mutex<bool>,
    /// Why a request failed.
    error: Mutex<Option<String>>,
    /// The day the requested title comes out.
    not_out: Mutex<Option<String>>,
    /// New titles are still to be read.
    unread: Mutex<bool>,
}

struct Facts(Arc<World>);

impl Lookup for Facts {
    fn item(&self, i: Id) -> Option<ItemBrief> {
        // 50..=59 episodes of series 40/41 (parent seasons 30/31), 40/41 series.
        let n = i.as_bytes()[0];
        let (kind, parent, title) = match n {
            40 | 41 => (ItemKind::Series, None, format!("Show {n}")),
            30 => (ItemKind::Season, Some(id(40)), "S1".to_owned()),
            31 => (ItemKind::Season, Some(id(41)), "S1".to_owned()),
            50..=52 => (ItemKind::Episode, Some(id(30)), format!("E{n}")),
            53 => (ItemKind::Episode, Some(id(31)), "E53".to_owned()),
            // Artists 10/11 (only 10 has a follower), albums 20/21 of 10 and 22 of 11.
            10 | 11 => (ItemKind::Artist, None, format!("Band {n}")),
            20 | 21 => (ItemKind::Album, Some(id(10)), format!("Album {n}")),
            22 => (ItemKind::Album, Some(id(11)), "Album 22".to_owned()),
            _ => return None,
        };
        Some(ItemBrief {
            kind,
            title,
            year: None,
            parent,
        })
    }
    fn request(&self, r: Id) -> Option<RequestBrief> {
        let (state, _) = *self.0.requests.lock().unwrap().get(&r)?;
        Some(RequestBrief {
            state,
            title: "Dune".into(),
            year: Some(2021),
            user: "ann".into(),
            updated_at: 0,
        })
    }
    fn request_extra(&self, r: Id) -> Option<RequestExtra> {
        let (state, by) = *self.0.requests.lock().unwrap().get(&r)?;
        Some(RequestExtra {
            owner: id(OWNER),
            approved_by: by,
            error: (state == RequestState::Failed).then(|| {
                let own = self.0.error.lock().unwrap().clone();
                own.unwrap_or_else(|| "Path is invalid".into())
            }),
            from_watchlist: false,
            not_out: self.0.not_out.lock().unwrap().clone(),
        })
    }
    fn issue(&self, _i: Id, _c: IssueChange, _k: Option<Id>) -> Option<IssueBrief> {
        let actor = *self.0.issue_actor.lock().unwrap();
        Some(IssueBrief {
            title: "Dune".into(),
            issue_type: IssueType::Video,
            season: 0,
            episode: 0,
            owner: id(OWNER),
            actor_id: actor,
            actor: "someone".into(),
            text: "no sound".into(),
        })
    }
}

impl NoticeFacts for Facts {
    fn open_titles(&self, _: Id, titles: &[Id]) -> HashSet<Id> {
        titles.iter().copied().collect()
    }
    fn may_see(&self, _: Id, rows: &[Notice]) -> Vec<bool> {
        vec![true; rows.len()]
    }
    fn unread(&self, _: &[Id]) -> bool {
        *self.0.unread.lock().unwrap()
    }
    fn active_user(&self, u: Id) -> bool {
        // OTHER stands for a disabled account here.
        u != id(OTHER)
    }
    fn issue_managers(&self) -> Vec<Id> {
        vec![id(MANAGER), id(ADMIN)]
    }
    fn request_managers(&self) -> Vec<Id> {
        self.0.request_managers.lock().unwrap().clone()
    }
    fn administrators(&self) -> Vec<Id> {
        vec![id(ADMIN)]
    }
    fn series_followers(&self, series: Id) -> Vec<Id> {
        if series == id(40) {
            vec![id(OWNER)]
        } else {
            Vec::new()
        }
    }
    fn artist_followers(&self, artist: Id) -> Vec<Id> {
        if artist == id(10) {
            vec![id(OWNER)]
        } else {
            Vec::new()
        }
    }
    fn music_managers(&self) -> Vec<Id> {
        let mut l = vec![id(MANAGER), id(ADMIN), id(OWNER)];
        l.retain(|u| *u != id(OWNER) || !*self.0.owner_only_asks.lock().unwrap());
        l
    }
    fn music_request(&self, r: Id) -> Option<MusicBrief> {
        let (state, by) = *self.0.music.lock().unwrap().get(&r)?;
        Some(MusicBrief {
            state,
            owner: id(OWNER),
            approved_by: by,
            title: "Discovery".into(),
            artist: Some("Daft Punk".into()),
            kind: "album".into(),
            error: self.0.error.lock().unwrap().clone(),
        })
    }
}

struct Rig {
    n: Notices,
    repo: FakeNotices,
    sink: FakeEventSink,
    w: Arc<World>,
}

fn rig() -> Rig {
    let w = Arc::new(World::default());
    let repo = FakeNotices::new();
    let sink = FakeEventSink::new();
    let n = Notices::new(NoticesConfig {
        repo: Arc::new(repo.clone()),
        lookup: Arc::new(Facts(Arc::clone(&w))),
        facts: Arc::new(Facts(Arc::clone(&w))),
        sink: Arc::new(sink.clone()),
        clock: Arc::new(|| 1_000),
        quiet: Duration::from_millis(10),
    });
    Rig { n, repo, sink, w }
}

/// `(user byte, event)` of every row.
fn rows(r: &Rig) -> Vec<(u8, NotifyEvent)> {
    r.repo
        .all()
        .iter()
        .map(|n| (n.user_id.as_bytes()[0], n.event))
        .collect()
}

#[test]
fn a_request_reaches_only_its_owner_and_only_once_per_state() {
    let r = rig();
    let req = id(70);
    for (state, by) in [
        (RequestState::Pending, None),
        (RequestState::Approved, Some(id(MANAGER))),
        (RequestState::Available, Some(id(MANAGER))),
        (RequestState::Declined, Some(id(MANAGER))),
        (RequestState::Failed, None),
    ] {
        r.w.requests.lock().unwrap().insert(req, (state, by));
        r.n.on_request(req);
        r.n.on_request(req); // the same state announced twice makes one row
    }
    assert_eq!(
        rows(&r),
        vec![
            (OWNER, NotifyEvent::RequestApproved),
            (OWNER, NotifyEvent::RequestAvailable),
            (OWNER, NotifyEvent::RequestDeclined),
            (OWNER, NotifyEvent::RequestFailed),
        ]
    );
    let all = r.repo.all();
    assert_eq!(all[0].title_key, "notice.request_approved");
    assert_eq!(all[0].args["title"], "Dune");
    assert_eq!(all[0].request_id, Some(req));
    // Every row was announced to the sockets, to its owner.
    let added = r.sink.events();
    assert_eq!(added.len(), 4);
    assert!(
        added
            .iter()
            .all(|e| matches!(e, Event::NoticeAdded { user, .. } if *user == id(OWNER)))
    );
}

#[test]
fn an_auto_approved_request_says_nothing_to_its_own_user() {
    let r = rig();
    r.w.requests
        .lock()
        .unwrap()
        .insert(id(71), (RequestState::Approved, Some(id(OWNER))));
    r.n.on_request(id(71));
    assert!(rows(&r).is_empty());
}

#[test]
fn music_requests_have_their_own_events_for_their_owner() {
    let r = rig();
    for (i, state) in [
        RequestState::Approved,
        RequestState::Available,
        RequestState::Declined,
        RequestState::Failed,
    ]
    .into_iter()
    .enumerate()
    {
        let req = id(80 + i as u8);
        r.w.music
            .lock()
            .unwrap()
            .insert(req, (state, Some(id(MANAGER))));
        r.n.on_music_request(req);
    }
    assert_eq!(
        rows(&r),
        vec![
            (OWNER, NotifyEvent::MusicRequestApproved),
            (OWNER, NotifyEvent::MusicRequestAvailable),
            (OWNER, NotifyEvent::MusicRequestDeclined),
            // As with films: who can do something about it hears it too.
            (MANAGER, NotifyEvent::MusicRequestFailed),
            (ADMIN, NotifyEvent::MusicRequestFailed),
            (OWNER, NotifyEvent::MusicRequestFailed),
        ]
    );
    assert_eq!(r.repo.all()[0].args["artist"], "Daft Punk");
}

/// Somebody took the title out of Radarr, Sonarr or Lidarr, or deleted it here: that is what they wanted, no failure.
#[test]
fn what_somebody_removed_is_not_told_as_a_failure() {
    use engine_domain::requests::{REMOVED_HERE, REMOVED_IN_LIDARR, REMOVED_THERE};
    let r = rig();
    *r.w.request_managers.lock().unwrap() = vec![id(MANAGER)];
    for (n, why) in [REMOVED_HERE, REMOVED_THERE, REMOVED_IN_LIDARR]
        .into_iter()
        .enumerate()
    {
        *r.w.error.lock().unwrap() = Some(why.into());
        let req = id(120 + n as u8);
        let failed = (RequestState::Failed, None);
        r.w.requests.lock().unwrap().insert(req, failed);
        r.w.music.lock().unwrap().insert(req, failed);
        r.n.on_request(req);
        r.n.on_music_request(req);
        assert!(rows(&r).is_empty(), "{why}");
    }
    // A real failure still is one.
    *r.w.error.lock().unwrap() = Some("Lidarr is not reachable".into());
    r.n.on_request(id(120));
    r.n.on_music_request(id(120));
    let l = rows(&r);
    assert!(l.contains(&(OWNER, NotifyEvent::RequestFailed)));
    assert!(l.contains(&(OWNER, NotifyEvent::MusicRequestFailed)));
}

/// Lidarr's words are for who decides; the person reads only that it did not work.
#[test]
fn a_failed_music_request_tells_the_reason_only_to_who_decides() {
    let r = rig();
    *r.w.owner_only_asks.lock().unwrap() = true;
    *r.w.error.lock().unwrap() = Some("Path is invalid".into());
    let req = id(130);
    let failed = (RequestState::Failed, None);
    r.w.music.lock().unwrap().insert(req, failed);
    r.n.on_music_request(req);
    r.n.on_music_request(req);
    let all = r.repo.all();
    let of = |n: &Notice| (n.user_id, n.args["reason"].is_string());
    let told: Vec<_> = all.iter().map(of).collect();
    assert_eq!(
        told,
        [(id(MANAGER), true), (id(ADMIN), true), (id(OWNER), false)]
    );
}

#[test]
fn a_waiting_music_request_tells_who_decides_once_and_not_its_owner() {
    let r = rig();
    let req = id(80);
    let put = |s| r.w.music.lock().unwrap().insert(req, (s, None));
    put(RequestState::Pending);
    r.n.on_music_request(req);
    r.n.on_music_request(req);
    assert_eq!(
        rows(&r),
        vec![
            (MANAGER, NotifyEvent::MusicRequestPending),
            (ADMIN, NotifyEvent::MusicRequestPending),
        ]
    );
    assert_eq!(r.repo.all()[0].args["title"], "Discovery");
    assert_eq!(r.repo.all()[0].args["artist"], "Daft Punk");
}

#[test]
fn issues_reach_managers_when_created_and_the_reporter_afterwards() {
    let r = rig();
    let issue = id(90);
    // Created by the reporter: both managers, not the reporter, not a bystander.
    *r.w.issue_actor.lock().unwrap() = Some(id(OWNER));
    r.n.on_issue(issue, IssueChange::Created, None);
    assert_eq!(
        rows(&r),
        vec![
            (MANAGER, NotifyEvent::IssueCreated),
            (ADMIN, NotifyEvent::IssueCreated)
        ]
    );
    // A manager comments: the reporter hears it, the commenting manager does not.
    *r.w.issue_actor.lock().unwrap() = Some(id(MANAGER));
    r.n.on_issue(issue, IssueChange::Comment, Some(id(91)));
    // The reporter answers: the managers hear it, not the reporter.
    *r.w.issue_actor.lock().unwrap() = Some(id(OWNER));
    r.n.on_issue(issue, IssueChange::Comment, Some(id(92)));
    // A manager resolves it: only the reporter.
    *r.w.issue_actor.lock().unwrap() = Some(id(ADMIN));
    r.n.on_issue(issue, IssueChange::Resolved, None);
    assert_eq!(
        rows(&r)[2..],
        [
            (OWNER, NotifyEvent::IssueComment),
            (MANAGER, NotifyEvent::IssueComment),
            (ADMIN, NotifyEvent::IssueComment),
            (OWNER, NotifyEvent::IssueResolved),
        ]
    );
    assert!(rows(&r).iter().all(|(u, _)| *u != OTHER));
    assert_eq!(r.repo.all()[0].issue_id, Some(issue));
}

#[test]
fn new_episodes_go_to_followers_of_that_series_only() {
    let r = rig();
    // Two episodes of series 40, one of series 41 (nobody follows it), a movie id unknown.
    r.n.on_added(&[id(50), id(51), id(53), id(99), id(50)]);
    assert_eq!(rows(&r), vec![(OWNER, NotifyEvent::NewEpisode)]);
    let n = &r.repo.all()[0];
    assert_eq!(n.item_id, Some(id(40)));
    assert_eq!(n.args["count"], 2);
    assert_eq!(n.args["title"], "Show 40");
}

/// Who may hear of a title is only known once its tags were read: the notice waits, and comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_about_a_new_title_waits_until_the_title_was_read() {
    let r = rig();
    *r.w.unread.lock().unwrap() = true;
    let (tx, rx) = tokio::sync::broadcast::channel(8);
    let _task = r.n.spawn(rx);
    let new = engine_domain::Event::LibraryChanged {
        added: vec![id(50)],
        updated: vec![],
        removed: vec![],
    };
    tx.send(new).unwrap();
    let done = engine_domain::Event::ScanProgress {
        library: id(1),
        state: engine_domain::ScanState::Done {
            stats: Default::default(),
        },
        searchable: true,
    };
    tx.send(done).unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(rows(&r), vec![]);
    *r.w.unread.lock().unwrap() = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !rows(&r).is_empty() {
            break;
        }
    }
    assert_eq!(rows(&r), vec![(OWNER, NotifyEvent::NewEpisode)]);
}

#[test]
fn a_new_album_goes_to_the_followers_of_its_artist_once_per_scan() {
    let r = rig();
    // Two albums of artist 10 (a follower), one of artist 11 (nobody follows it), a track-like
    // unknown id, and album 20 named twice.
    r.n.on_added(&[id(20), id(22), id(21), id(99), id(20)]);
    assert_eq!(rows(&r), vec![(OWNER, NotifyEvent::NewAlbum)]);
    let n = &r.repo.all()[0];
    assert_eq!(n.title_key, "notice.new_album");
    assert_eq!(n.item_id, Some(id(10)));
    assert_eq!(n.args["artist"], "Band 10");
    assert_eq!(n.args["title"], "Album 20");
    assert_eq!(n.args["count"], 2);
    // The person can switch the inbox row of this event off.
    let r = rig();
    r.n.set_settings(id(OWNER), &[("new_album".into(), Some(false), None)])
        .unwrap();
    r.n.on_added(&[id(20)]);
    assert!(rows(&r).is_empty());
}

/// A new issue by the owner: one row each for the manager and the administrator.
fn issue_rows(r: &Rig) {
    *r.w.issue_actor.lock().unwrap() = Some(id(OWNER));
    r.n.on_issue(id(90), IssueChange::Created, None);
}

#[test]
fn a_newer_version_reaches_the_administrators() {
    let r = rig();
    r.n.on_update_available("0.2.0");
    assert_eq!(rows(&r), vec![(ADMIN, NotifyEvent::UpdateAvailable)]);
}

#[test]
fn a_person_can_switch_an_inbox_event_off() {
    let r = rig();
    r.n.set_settings(
        id(OWNER),
        &[("request_available".into(), Some(false), None)],
    )
    .unwrap();
    r.w.requests
        .lock()
        .unwrap()
        .insert(id(72), (RequestState::Available, Some(id(MANAGER))));
    r.n.on_request(id(72));
    assert!(rows(&r).is_empty());
    // Settings: defaults for the rest until changed.
    let s = r.n.settings(id(OWNER)).unwrap();
    assert_eq!(s.len(), NotifyEvent::NOTICE_EVENTS.len());
    let get = |e: NotifyEvent| -> NoticePref { *s.iter().find(|p| p.event == e).unwrap() };
    assert!(!get(NotifyEvent::RequestAvailable).inbox);
    assert!(get(NotifyEvent::NewEpisode).alert);
    assert!(!get(NotifyEvent::RequestApproved).alert);
    assert!(
        r.n.set_settings(id(OWNER), &[("item_added".into(), Some(true), None)])
            .is_err()
    );
}

#[test]
fn own_rows_only_and_a_foreign_id_is_not_found() {
    let r = rig();
    issue_rows(&r);
    let admin_row = r
        .repo
        .all()
        .iter()
        .find(|n| n.user_id == id(ADMIN))
        .unwrap()
        .id;
    assert!(r.n.read(id(OWNER), &[admin_row]).is_err());
    assert_eq!(r.n.unread_count(id(ADMIN)).unwrap(), 1);
    r.n.read(id(ADMIN), &[admin_row]).unwrap();
    assert_eq!(r.n.unread_count(id(ADMIN)).unwrap(), 0);
}

#[test]
fn retention_removes_what_is_older_than_ninety_days() {
    let r = rig();
    issue_rows(&r); // created_at 1_000
    assert_eq!(r.n.prune().unwrap(), 0);
    let late = Notices::new(NoticesConfig {
        repo: Arc::new(r.repo.clone()),
        lookup: Arc::new(Facts(Arc::clone(&r.w))),
        facts: Arc::new(Facts(Arc::clone(&r.w))),
        sink: Arc::new(r.sink.clone()),
        clock: Arc::new(|| 91 * 86_400_000),
        quiet: Duration::from_millis(10),
    });
    assert_eq!(late.prune().unwrap(), 2);
    assert!(r.repo.all().is_empty());
}

#[test]
fn a_device_token_is_shown_once_and_found_by_its_hash() {
    let r = rig();
    let (d, token) =
        r.n.add_device(id(OWNER), "ios", "ios-player", "iPhone")
            .unwrap();
    assert_eq!(r.n.device_for_token(&token).unwrap().unwrap().id, d.id);
    assert!(r.n.device_for_token("wrong").unwrap().is_none());
    assert!(!format!("{d:?}").contains(&token));
    assert!(r.n.delete_device(id(OTHER), d.id).is_err());
    r.n.delete_device(id(OWNER), d.id).unwrap();
    assert!(r.n.device_for_token(&token).unwrap().is_none());
}

#[test]
fn a_disabled_users_device_gets_no_stream() {
    let r = rig();
    let (_, token) =
        r.n.add_device(id(OTHER), "ios", "ios-player", "iPhone")
            .unwrap();
    assert!(r.n.device_for_token(&token).unwrap().is_none());
    assert!(!r.n.user_active(id(OTHER)));
    assert!(r.n.user_active(id(OWNER)));
}

#[test]
fn a_failed_request_tells_its_owner_and_the_managers_and_only_they_read_why() {
    let r = rig();
    *r.w.request_managers.lock().unwrap() = vec![id(MANAGER), id(ADMIN)];
    let fail = |n: u8| {
        r.w.requests
            .lock()
            .unwrap()
            .insert(id(n), (RequestState::Failed, None));
        r.n.on_request(id(n));
        r.n.on_request(id(n));
    };
    fail(74);
    assert_eq!(
        rows(&r),
        vec![
            (MANAGER, NotifyEvent::RequestFailed),
            (ADMIN, NotifyEvent::RequestFailed),
            (OWNER, NotifyEvent::RequestFailed),
        ]
    );
    let all = r.repo.all();
    assert_eq!(all[0].args["reason"], "Path is invalid");
    assert!(all[2].args["reason"].is_null());
    // An owner who manages requests hears it once, with the reason.
    *r.w.request_managers.lock().unwrap() = vec![id(OWNER)];
    fail(75);
    let all = r.repo.all();
    assert_eq!(all.len(), 4);
    assert_eq!(all[3].args["reason"], "Path is invalid");
}

#[test]
fn a_pending_request_tells_every_manager_once_and_not_its_owner() {
    let r = rig();
    // the owner manages requests too: still not told about their own request
    *r.w.request_managers.lock().unwrap() = vec![id(MANAGER), id(ADMIN), id(OWNER)];
    let req = id(71);
    r.w.requests
        .lock()
        .unwrap()
        .insert(req, (RequestState::Pending, None));
    r.n.on_request(req);
    r.n.on_request(req);
    assert_eq!(
        rows(&r),
        vec![
            (MANAGER, NotifyEvent::RequestPending),
            (ADMIN, NotifyEvent::RequestPending),
        ]
    );
    assert_eq!(r.repo.all()[0].title_key, "notice.request_pending");
}
