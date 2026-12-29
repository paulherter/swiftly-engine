//! The rules of `NoticeRepo`, run against the fake and against `engine-db`:
//! only own rows, the id only grows, a request state is announced once, `after=` catches up
//! oldest first, a foreign id is `NotFound` and changes nothing, 90-day retention.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::notice::{
    DEVICES_PER_PERSON, DevicePush, NOTICE_KEEP_MS, NewNotice, Notice, NoticeDevice, NoticePref,
    NoticeRepo,
};
use engine_domain::{EngineError, Id, NotifyEvent};
use serde_json::json;

fn new(user: Id, event: NotifyEvent, at: i64) -> NewNotice {
    NewNotice {
        user_id: user,
        event,
        item_id: None,
        request_id: None,
        issue_id: None,
        args: json!({"title": "Dune"}),
        created_at: at,
    }
}

fn device(id: u8, user: Id, hash: &str) -> NoticeDevice {
    NoticeDevice {
        id: Id::from_bytes([id; 16]),
        user_id: user,
        platform: "ios".into(),
        app: "ios-player".into(),
        name: "iPhone".into(),
        token_hash: hash.into(),
        created_at: 5,
        last_seen_at: 5,
        lang: None,
        session_id: None,
        push: None,
        delivered_upto: 0,
        delivered_at: None,
    }
}

/// `a` and `b` are two existing users.
pub fn contract(repo: &dyn NoticeRepo, a: Id, b: Id) {
    // Insert: the id only grows, text key and args are stored, nothing is read yet.
    let n1 = repo
        .insert(&new(a, NotifyEvent::RequestAvailable, 100))
        .unwrap()
        .unwrap();
    let n2 = repo
        .insert(&new(a, NotifyEvent::IssueResolved, 200))
        .unwrap()
        .unwrap();
    let n3 = repo
        .insert(&new(b, NotifyEvent::NewEpisode, 300))
        .unwrap()
        .unwrap();
    assert!(n1.id < n2.id && n2.id < n3.id);
    assert_eq!(n1.title_key, "notice.request_available");
    assert_eq!(n1.args, json!({"title": "Dune"}));
    assert_eq!(n1.read_at, None);

    // Only own rows: newest first for the list, oldest first after a cursor.
    let ids =
        |v: Vec<engine_domain::notice::Notice>| v.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(ids(repo.list_recent(a, 10).unwrap()), [n2.id, n1.id]);
    assert_eq!(ids(repo.list_recent(b, 10).unwrap()), [n3.id]);
    assert_eq!(ids(repo.list_after(a, n1.id, 10).unwrap()), [n2.id]);
    assert_eq!(ids(repo.list_after(a, 0, 1).unwrap()), [n1.id]);
    assert!(repo.list_after(b, n3.id, 10).unwrap().is_empty());

    // A state of a request is announced once to a person.
    let r = Id::from_bytes([9; 16]);
    let mut dup = new(a, NotifyEvent::RequestApproved, 400);
    dup.request_id = Some(r);
    assert!(repo.insert(&dup).unwrap().is_some());
    assert!(repo.insert(&dup).unwrap().is_none());
    dup.event = NotifyEvent::RequestAvailable;
    assert!(repo.insert(&dup).unwrap().is_some());

    // Reading: own ids only; one foreign id changes nothing.
    assert_eq!(repo.unread_count(a).unwrap(), 4);
    assert!(matches!(
        repo.mark_read(a, &[n1.id, n3.id], 500),
        Err(EngineError::NotFound)
    ));
    assert_eq!(repo.unread_count(a).unwrap(), 4);
    assert!(matches!(
        repo.mark_read(a, &[99_999], 500),
        Err(EngineError::NotFound)
    ));
    repo.mark_read(a, &[n1.id], 500).unwrap();
    repo.mark_read(a, &[n1.id], 600).unwrap();
    assert_eq!(repo.unread_count(a).unwrap(), 3);
    let ids = |v: Vec<Notice>| -> Vec<i64> { v.iter().map(|n| n.id).collect() };
    let unread = ids(repo.unread(a).unwrap());
    assert_eq!(unread.len(), 3);
    assert!(unread.is_sorted() && !unread.contains(&n1.id));
    // A page that ends before an id, newest first.
    let all = ids(repo.list_recent(a, 10).unwrap());
    assert_eq!(ids(repo.list_before(a, all[1], 2).unwrap()), all[2..4]);
    let first = repo.list_after(a, 0, 1).unwrap().remove(0);
    assert_eq!(first.read_at, Some(500));
    assert_eq!(repo.unread_count(b).unwrap(), 1);
    assert_eq!(repo.mark_all_read(a, 700).unwrap(), 3);
    assert_eq!(repo.unread_count(a).unwrap(), 0);
    assert_eq!(repo.unread_count(b).unwrap(), 1);

    // Taken out of the list: own ids only, and gone from every list.
    assert!(matches!(
        repo.remove(a, &[n1.id, n3.id], 800),
        Err(EngineError::NotFound)
    ));
    assert_eq!(repo.list_recent(a, 10).unwrap().len(), 4);
    repo.remove(a, &[n1.id], 800).unwrap();
    repo.remove(a, &[n1.id], 900).unwrap();
    let gone = |v: Vec<Notice>| v.len() == 3 && v.iter().all(|n| n.id != n1.id);
    assert!(gone(repo.list_recent(a, 10).unwrap()));
    assert!(gone(repo.list_after(a, 0, 10).unwrap()));

    // The same state announced again brings a removed one not back.
    let once = NewNotice {
        request_id: Some(b),
        ..new(b, NotifyEvent::RequestAvailable, 150)
    };
    let n = repo.insert(&once).unwrap().unwrap();
    repo.remove(b, &[n.id], 800).unwrap();
    assert!(repo.insert(&once).unwrap().is_none());
    assert_eq!(repo.list_recent(b, 10).unwrap().len(), 1);

    // Retention: only rows older than the cut go.
    let now = NOTICE_KEEP_MS + 1_000;
    repo.insert(&new(b, NotifyEvent::NewAlbum, now)).unwrap();
    assert_eq!(repo.prune_before(now - NOTICE_KEEP_MS).unwrap(), 6);
    assert_eq!(repo.list_recent(b, 10).unwrap().len(), 1);
    assert!(repo.list_recent(a, 10).unwrap().is_empty());
    // The id is never reused after a delete.
    let n = repo
        .insert(&new(a, NotifyEvent::NewEpisode, now))
        .unwrap()
        .unwrap();
    assert!(n.id > n3.id);

    // Choices are per person; events never set are missing.
    assert!(repo.prefs(a).unwrap().is_empty());
    repo.set_prefs(
        a,
        &[NoticePref {
            event: NotifyEvent::NewEpisode,
            inbox: false,
            alert: false,
        }],
    )
    .unwrap();
    repo.set_prefs(
        a,
        &[NoticePref {
            event: NotifyEvent::NewEpisode,
            inbox: true,
            alert: false,
        }],
    )
    .unwrap();
    let p = repo.prefs(a).unwrap();
    assert_eq!(p.len(), 1);
    assert!(p[0].inbox && !p[0].alert);
    assert!(repo.prefs(b).unwrap().is_empty());

    // Devices: own only, found by token hash, a foreign delete is NotFound.
    repo.add_device(&device(1, a, "h-a")).unwrap();
    repo.add_device(&device(2, b, "h-b")).unwrap();
    assert_eq!(repo.devices(a).unwrap().len(), 1);
    assert_eq!(repo.device_by_token("h-b").unwrap().unwrap().user_id, b);
    assert!(repo.device_by_token("nope").unwrap().is_none());
    repo.touch_device(Id::from_bytes([1; 16]), 99).unwrap();
    assert_eq!(repo.devices(a).unwrap()[0].last_seen_at, 99);
    assert!(matches!(
        repo.delete_device(a, Id::from_bytes([2; 16])),
        Err(EngineError::NotFound)
    ));
    assert_eq!(repo.devices(b).unwrap().len(), 1);
    repo.delete_device(a, Id::from_bytes([1; 16])).unwrap();
    assert!(repo.devices(a).unwrap().is_empty());
    assert!(repo.device_by_token("h-a").unwrap().is_none());
}

/// A push that waits longer than the relay ever asks for was put off while the clock ran ahead: it is
/// due. `a` is an existing user without devices.
pub fn push_clock_contract(repo: &dyn NoticeRepo, a: Id) {
    let phone = Id::from_bytes([11; 16]);
    let to = DevicePush {
        handle: "h".into(),
        key: "key".into(),
        set_at: 7,
    };
    repo.add_device(&device(11, a, "hash-11")).unwrap();
    repo.set_device_push(a, phone, Some(&to)).unwrap();
    let new = new(a, NotifyEvent::NewEpisode, 100);
    let n = repo.insert(&new).unwrap().unwrap().id;
    repo.queue_push(a, n, 100, 103).unwrap();
    let (now, day) = (1_800_000_000_000, 86_400_000);
    for (wait, due) in [(0, true), (1, false), (day, false), (3650 * day, true)] {
        repo.retry_push(n, phone, 1, now + wait).unwrap();
        let found = !repo.due_pushes(now, None, 9).unwrap().is_empty();
        assert_eq!(found, due, "{wait} ms");
    }
}

/// The rules of the way to a phone: who is queued, receipts, retries, removal. `a` and `b` are two
/// existing users without devices.
pub fn push_contract(repo: &dyn NoticeRepo, a: Id, b: Id) {
    let id = |n: u8| Id::from_bytes([n; 16]);
    let to = |handle: &str, set_at| DevicePush {
        handle: handle.into(),
        key: "key".into(),
        set_at,
    };
    let put = |user, at| {
        repo.insert(&new(user, NotifyEvent::NewEpisode, at))
            .unwrap()
            .unwrap()
            .id
    };
    for (n, user) in [(11, a), (12, a), (13, b), (14, a)] {
        repo.add_device(&device(n, user, &format!("hash-{n}")))
            .unwrap();
    }
    // A foreign device cannot be changed; 14 never asked for pushes.
    assert!(matches!(
        repo.set_device_push(b, id(11), Some(&to("x", 1))),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        repo.set_device_lang(b, id(11), Some("en")),
        Err(EngineError::NotFound)
    ));
    for (n, user) in [(11, a), (12, a), (13, b)] {
        repo.set_device_push(user, id(n), Some(&to(&format!("h{n}"), 7)))
            .unwrap();
    }
    repo.set_device_lang(a, id(11), Some("en")).unwrap();
    let d = &repo.devices(a).unwrap()[0];
    assert_eq!(d.lang.as_deref(), Some("en"));
    assert_eq!(d.push, Some(to("h11", 7)));

    // Every phone of the person, nobody else's, once.
    let (n1, n2) = (put(a, 100), put(a, 200));
    assert_eq!(repo.queue_push(a, n1, 100, 103).unwrap(), 2);
    assert_eq!(repo.queue_push(a, n1, 100, 103).unwrap(), 0);
    assert_eq!(repo.queue_push(a, n2, 200, 203).unwrap(), 2);
    assert!(repo.due_pushes(102, None, 9).unwrap().is_empty());
    assert_eq!(repo.next_push_after(0).unwrap(), Some(103));
    assert_eq!(repo.next_push_after(103).unwrap(), Some(203));
    let all = [(n1, id(11)), (n1, id(12)), (n2, id(11)), (n2, id(12))];
    assert_eq!(repo.due_pushes(300, None, 9).unwrap(), all);
    assert_eq!(repo.due_pushes(300, Some(all[0]), 2).unwrap(), all[1..3]);

    // The envelope is kept over a retry, and made again for a new key or language.
    let phone = |n| repo.push_job(n, id(11)).unwrap().unwrap().device;
    assert!(repo.save_push_envelope(n1, &phone(n1), "sealed").unwrap());
    let old = phone(n1);
    repo.retry_push(n1, id(11), 1, 400).unwrap();
    let job = repo.push_job(n1, id(11)).unwrap().unwrap();
    assert_eq!((job.attempt, job.envelope.as_deref()), (1, Some("sealed")));
    assert_eq!((job.notice.id, job.device.id), (n1, id(11)));
    assert_eq!(repo.due_pushes(300, None, 9).unwrap(), all[1..]);
    repo.set_device_push(a, id(11), Some(&to("h11b", 8)))
        .unwrap();
    let job = repo.push_job(n1, id(11)).unwrap().unwrap();
    assert_eq!((job.attempt, job.envelope), (1, None));
    // What was made for the phone as it was before is not kept.
    assert!(!repo.save_push_envelope(n1, &old, "late").unwrap());
    let now = phone(n1);
    repo.set_device_lang(a, id(11), Some("de")).unwrap();
    assert!(!repo.save_push_envelope(n1, &now, "late").unwrap());
    assert_eq!(repo.push_job(n1, id(11)).unwrap().unwrap().envelope, None);
    repo.set_device_lang(a, id(11), Some("en")).unwrap();
    // A phone that is held stays so for what is queued later; a hold of more than a day is none.
    repo.hold_pushes(id(12), 500).unwrap();
    assert_eq!(repo.due_pushes(300, None, 9).unwrap(), [(n2, id(11))]);
    let n3 = put(a, 300);
    repo.queue_push(a, n3, 300, 303).unwrap();
    assert_eq!(
        repo.due_pushes(499, None, 9).unwrap()[1..],
        [(n2, id(11)), (n3, id(11))]
    );
    assert!(
        repo.due_pushes(500, None, 9)
            .unwrap()
            .contains(&(n3, id(12)))
    );
    repo.drop_push(n3, id(11)).unwrap();
    repo.drop_push(n3, id(12)).unwrap();
    repo.hold_pushes(id(12), 86_400_000 + 1_000).unwrap();
    repo.queue_push(a, n3, 300, 303).unwrap();
    assert!(
        repo.due_pushes(303, None, 9)
            .unwrap()
            .contains(&(n3, id(12)))
    );
    // Read: exactly these, and nothing of anybody else.
    repo.ack_read(id(11), &[n3, put(b, 300), 9_999], 304)
        .unwrap();
    assert!(repo.push_job(n3, id(11)).unwrap().is_none());
    assert!(repo.push_job(n2, id(11)).unwrap().is_some());
    let d = &repo.devices(a).unwrap()[0];
    assert_eq!((d.delivered_upto, d.delivered_at), (n3, Some(304)));
    repo.drop_push(n3, id(12)).unwrap();
    let page = |before| -> Vec<i64> {
        let rows = repo.list_before(a, before, 2).unwrap();
        rows.iter().map(|n| n.id).collect()
    };
    assert_eq!((page(i64::MAX), page(n3)), (vec![n3, n2], vec![n2, n1]));
    repo.mark_read(a, &[n2], 305).unwrap();
    let unread = repo.unread(a).unwrap();
    assert!(unread.iter().any(|n| n.id == n1) && unread.iter().all(|n| n.id != n2));
    assert_eq!(unread.len() as u32, repo.unread_count(a).unwrap());

    // A receipt speaks for its own notice, never for an older one: that may have been hidden. A foreign
    // notice is no receipt. The time is that of the first word about the newest.
    let foreign = put(b, 300);
    assert!(!repo.ack_device(id(11), foreign, 900).unwrap());
    assert!(repo.ack_device(id(11), n2, 901).unwrap());
    assert!(repo.push_job(n1, id(11)).unwrap().is_some());
    assert!(repo.push_job(n2, id(11)).unwrap().is_none());
    assert!(repo.ack_device(id(11), n2, 902).unwrap());
    assert!(repo.push_job(n1, id(11)).unwrap().is_some());
    let d = &repo.devices(a).unwrap()[0];
    assert_eq!((d.delivered_upto, d.delivered_at), (n3, Some(304)));
    assert!(repo.ack_device(id(11), n1, 903).unwrap());
    assert_eq!(repo.devices(a).unwrap()[0].delivered_upto, n3);

    // What the app was not shown is kept until it has it or it is read, own notices only.
    let kept = || -> Vec<i64> {
        let rows = repo.withheld(id(11)).unwrap();
        rows.iter().map(|n| n.id).collect()
    };
    let n4 = put(a, 310);
    repo.withhold(id(11), &[n4, n1, foreign, 9_999]).unwrap();
    repo.withhold(id(11), &[n1]).unwrap();
    assert_eq!(kept(), [n1, n4]);
    assert!(repo.withheld(id(12)).unwrap().is_empty());
    repo.ack_device(id(11), n1, 904).unwrap();
    assert_eq!(kept(), [n4]);
    repo.mark_read(a, &[n4], 905).unwrap();
    assert!(kept().is_empty());
    // When notices of one event came, both ends included.
    let at = |since, now| repo.times(a, NotifyEvent::NewEpisode, since, now).unwrap();
    assert_eq!(
        (at(100, 300), at(101, 299)),
        (vec![100, 200, 300], vec![200])
    );
    assert!(repo.times(b, NotifyEvent::Test, 0, 999).unwrap().is_empty());

    // A wait of the relay ends with the handle it was about, and with the relay itself. An open app
    // keeps its moment.
    let due = |at| repo.due_pushes(at, None, 99).unwrap();
    let mine = |at| due(at).iter().any(|p| *p == (n4, id(12)));
    repo.queue_push(a, n4, 10_000, 13_000).unwrap();
    repo.hold_pushes(id(12), 90_000).unwrap();
    repo.set_device_push(a, id(12), Some(&to("h12", 20_000)))
        .unwrap();
    assert!(!mine(89_999), "the same handle waits on");
    repo.set_device_push(a, id(12), Some(&to("h12c", 11_000)))
        .unwrap();
    assert!(!mine(12_999) && mine(13_000));
    repo.hold_pushes(id(12), 90_000).unwrap();
    repo.retry_push(n4, id(12), 3, 95_000).unwrap();
    repo.forget_holds(20_000).unwrap();
    assert!(!mine(19_999) && mine(20_000));
    assert_eq!(repo.push_job(n4, id(12)).unwrap().unwrap().attempt, 0);
    let n5 = put(a, 320);
    repo.queue_push(a, n5, 21_000, 24_000).unwrap();
    assert!(
        due(24_000).contains(&(n5, id(12))),
        "and holds nothing later"
    );
    for n in [n4, n5] {
        repo.drop_push(n, id(11)).unwrap();
        repo.drop_push(n, id(12)).unwrap();
    }
    repo.set_device_push(a, id(12), Some(&to("h12", 7)))
        .unwrap();

    // An old handle that turned out dead does not take the new one along.
    repo.forget_device_push(id(12), "other").unwrap();
    assert!(repo.push_job(n1, id(12)).unwrap().is_some());
    repo.forget_device_push(id(12), "h12").unwrap();
    assert!(repo.push_job(n1, id(12)).unwrap().is_none());
    assert_eq!(repo.devices(a).unwrap()[1].push, None);

    // Old ones go, a removed device takes its own along.
    repo.queue_push(b, foreign, 300, 300).unwrap();
    assert_eq!(repo.drop_pushes_before(300).unwrap(), 0);
    assert_eq!(repo.drop_pushes_before(301).unwrap(), 1);
    repo.queue_push(b, foreign, 300, 300).unwrap();
    repo.drop_push(foreign, id(13)).unwrap();
    assert_eq!(repo.next_push_after(0).unwrap(), None);
    repo.queue_push(b, foreign, 300, 300).unwrap();
    repo.delete_device(b, id(13)).unwrap();
    assert_eq!(repo.next_push_after(0).unwrap(), None);

    // Unseen ones are cleaned up; the number of one person's is bounded, oldest out first.
    repo.touch_device(id(14), 1000).unwrap();
    assert_eq!(repo.prune_devices_before(1000).unwrap(), 2);
    assert_eq!(repo.devices(a).unwrap().len(), 1);
    for n in 0..DEVICES_PER_PERSON as u8 {
        let mut d = device(100 + n, a, &format!("many-{n}"));
        d.last_seen_at = 2000 + i64::from(n);
        repo.add_device(&d).unwrap();
    }
    let left = repo.devices(a).unwrap();
    assert_eq!(left.len(), DEVICES_PER_PERSON as usize);
    assert!(left.iter().all(|d| d.id != id(14)));
}
