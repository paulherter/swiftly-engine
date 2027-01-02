//! Somebody asks for a title to be deleted, and an administrator says yes or no: on the same real disk as the deleting itself.

use engine_domain::delete_asks::{DeleteAsk, DeleteAskState as S};
use engine_domain::requests::{RequestPerm, RequestRights};
use engine_domain::{NewUser, Policy, UserRepo};
use engine_requests::NewDeleteAsk;

use super::*;

fn person(r: &Rig, name: &str) -> Actor {
    let new = NewUser {
        name: name.into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    Actor {
        id: UserRepo::create(&r.store, new).unwrap().id,
        admin: false,
    }
}

fn manager(r: &Rig, name: &str) -> Actor {
    let a = person(r, name);
    let mut rights = RequestRights::default();
    rights.grant(RequestPerm::MANAGE_REQUESTS);
    r.svc.set_rights(&r.admin, Some(a.id), &rights).unwrap();
    a
}

fn closed() -> Sight {
    Arc::new(|ids| Ok(ids.to_vec()))
}

async fn wants(r: &Rig, a: &Actor, item: Id, seasons: &[u32]) -> Result<DeleteAsk, Refusal> {
    let n = NewDeleteAsk {
        item,
        seasons: seasons.to_vec(),
        reason: Some(" too big ".into()),
    };
    r.svc.ask_to_delete(a, n, &no_limits()).await
}

async fn yes(
    r: &Rig,
    a: &Actor,
    ask: &DeleteAsk,
    pick: impl Fn(&PartView) -> bool,
) -> Result<(TitleDeleted, DeleteAsk), Refusal> {
    let p = look(r, ask.item_id).await;
    let l = p.parts.iter().filter(|x| pick(x));
    let parts: Vec<String> = l.map(|x| x.id.clone()).collect();
    let files = everything(&p, &parts);
    let what = (p.fingerprint.as_str(), &parts[..], &files[..]);
    r.svc
        .approve_delete_ask(a, ask.id, what, &no_limits())
        .await
}

fn state(r: &Rig, ask: &DeleteAsk) -> S {
    let all = |i| r.svc.delete_ask(&r.admin, i, &no_limits()).unwrap().state;
    all(ask.id)
}

fn is(no: &Refusal, want: &EngineError) -> bool {
    matches!(no, Refusal::Engine(e) if e == want)
}

fn is_over<T: std::fmt::Debug>(no: Result<T, EngineError>) {
    assert!(
        matches!(&no, Err(EngineError::Invalid { field, .. }) if field == "state"),
        "{no:?}"
    );
}

#[tokio::test]
async fn two_people_make_one_entry_and_a_yes_deletes_the_film() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let (anna, ben) = (person(&r, "anna"), person(&r, "ben"));
    let a = wants(&r, &anna, film, &[]).await.unwrap();
    assert_eq!((a.state, a.title.is_empty()), (S::Open, false));
    assert_eq!(a.people[0].reason.as_deref(), Some("too big"));
    let b = wants(&r, &ben, film, &[]).await.unwrap();
    // Asked again: still one entry, and each of them in it once.
    wants(&r, &ben, film, &[]).await.unwrap();
    assert_eq!(a.id, b.id);
    let list = |who: &Actor, own| {
        let l = r
            .svc
            .list_delete_asks(who, None, own, (0, 50), &no_limits());
        l.unwrap().0
    };
    let all = list(&r.admin, (false, false));
    assert_eq!((all.len(), all[0].people.len()), (1, 2));
    let names = r.svc.asker_names(&r.admin, &all).unwrap();
    assert_eq!(names.len(), 2);
    assert!(r.svc.asker_names(&anna, &all).unwrap().is_empty());
    assert!(list(&r.admin, (true, false)).is_empty());
    assert_eq!(list(&anna, (false, false)).len(), 1);
    assert!(list(&person(&r, "eve"), (false, false)).is_empty());

    let (done, now) = yes(&r, &r.admin, &a, |_| true).await.unwrap();
    assert!(done.done && done.item_gone && !there(&path), "{done:?}");
    assert_eq!((now.state, now.decided_by), (S::Deleted, Some(r.admin.id)));
}

#[tokio::test]
async fn nothing_goes_without_an_administrator() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let (anna, max) = (person(&r, "anna"), manager(&r, "max"));
    let a = wants(&r, &anna, film, &[]).await.unwrap();
    for who in [&anna, &max] {
        let no = yes(&r, who, &a, |_| true).await.unwrap_err();
        assert!(is(&no, &EngineError::Forbidden), "{no:?}");
        let no = r.svc.delete_ask_done(who, a.id, &no_limits());
        assert_eq!(no, Err(EngineError::Forbidden));
    }
    let no = r.svc.decline_delete_ask(&anna, a.id, None, &no_limits());
    assert_eq!(no, Err(EngineError::Forbidden));
    // A stranger does not even learn that it is there.
    let eve = person(&r, "eve");
    let no = r.svc.withdraw_delete_ask(&eve, a.id, &no_limits());
    assert_eq!(no, Err(EngineError::NotFound));
    assert!(there(&path) && r.changes().is_empty());
    let no = r
        .svc
        .decline_delete_ask(&max, a.id, Some(" stays "), &no_limits());
    let no = no.unwrap();
    assert_eq!(
        (no.state, no.answer.as_deref()),
        (S::Declined, Some("stays"))
    );
    // Said no: nothing can be decided twice, and it can be asked for again.
    is_over(r.svc.decline_delete_ask(&max, a.id, None, &no_limits()));
    assert!(yes(&r, &r.admin, &a, |_| true).await.is_err() && there(&path));
    assert_ne!(wants(&r, &anna, film, &[]).await.unwrap().id, a.id);
}

#[tokio::test]
async fn who_may_not_ask_or_may_not_see_the_title_gets_nowhere() {
    let r = rig();
    let (_d, film, _path) = plain_film(&r);
    let anna = person(&r, "anna");
    let n = || NewDeleteAsk {
        item: film,
        seasons: vec![],
        reason: None,
    };
    let no = r.svc.ask_to_delete(&anna, n(), &closed()).await;
    assert!(is(&no.unwrap_err(), &EngineError::NotFound));
    let no = r.svc.delete_ask_of(&anna, film, &closed()).await;
    assert!(is(&no.unwrap_err(), &EngineError::NotFound));
    let a = wants(&r, &anna, film, &[]).await.unwrap();
    // The title closed for them since: the entry is gone from their sight, for an administrator with limits as well.
    for who in [&anna, &r.admin] {
        let l = r
            .svc
            .list_delete_asks(who, None, (false, false), (0, 9), &closed());
        assert_eq!(l.unwrap(), (vec![], 0));
        let no = r.svc.delete_ask(who, a.id, &closed());
        assert_eq!(no, Err(EngineError::NotFound));
    }
    let off = RequestRights {
        ask_delete: Some(false),
        ..RequestRights::default()
    };
    r.svc.set_rights(&r.admin, Some(anna.id), &off).unwrap();
    let no = wants(&r, &anna, film, &[]).await.unwrap_err();
    assert!(is(&no, &EngineError::Forbidden));
    let (may, mine) = r
        .svc
        .delete_ask_of(&anna, film, &no_limits())
        .await
        .unwrap();
    assert_eq!((may, mine.map(|x| x.id)), (false, Some(a.id)));
    // What they asked for before can still be taken back.
    let back = r.svc.withdraw_delete_ask(&anna, a.id, &no_limits());
    assert_eq!(back.unwrap().state, S::Withdrawn);
}

#[tokio::test]
async fn a_wish_taken_back_is_not_granted_late() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let (anna, ben) = (person(&r, "anna"), person(&r, "ben"));
    let a = wants(&r, &anna, film, &[]).await.unwrap();
    wants(&r, &ben, film, &[]).await.unwrap();
    r.svc
        .withdraw_delete_ask(&anna, a.id, &no_limits())
        .unwrap();
    assert_eq!(state(&r, &a), S::Open, "ben still wants it");
    r.svc.withdraw_delete_ask(&ben, a.id, &no_limits()).unwrap();
    assert_eq!(state(&r, &a), S::Withdrawn);
    let no = yes(&r, &r.admin, &a, |_| true).await.unwrap_err();
    is_over(match no {
        Refusal::Engine(e) => Err::<(), _>(e),
        x => panic!("{x:?}"),
    });
    assert!(there(&path) && r.changes().is_empty());
}

#[tokio::test]
async fn nobody_decides_while_it_is_being_deleted() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let (anna, max) = (person(&r, "anna"), manager(&r, "max"));
    let a = wants(&r, &anna, film, &[]).await.unwrap();
    let (svc, id, seen) = (r.svc.clone(), a.id, Arc::new(Mutex::new(Vec::new())));
    let out = Arc::clone(&seen);
    r.world.lock().unwrap().after_quiet = Some(Box::new(move |_| {
        let mut l = out.lock().unwrap();
        l.push(svc.withdraw_delete_ask(&anna, id, &no_limits()));
        l.push(svc.decline_delete_ask(&max, id, None, &no_limits()));
    }));
    let (one, two) = tokio::join!(
        yes(&r, &r.admin, &a, |_| true),
        yes(&r, &r.admin, &a, |_| true)
    );
    assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(seen.len(), 2);
    seen.into_iter().for_each(is_over);
    assert_eq!((state(&r, &a), there(&path)), (S::Deleted, false));
}

#[tokio::test]
async fn a_delete_that_breaks_off_leaves_the_entry_open() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let a = wants(&r, &person(&r, "anna"), film, &[]).await.unwrap();
    r.world.lock().unwrap().after_quiet = Some(Box::new(|w| {
        w.movies.get_mut(&1).unwrap()["tmdbId"] = json!(77);
    }));
    let (done, now) = yes(&r, &r.admin, &a, |_| true).await.unwrap();
    assert!(!done.done && there(&path));
    assert_eq!(now.state, S::Open);
    // And it can be decided again.
    let no = r.svc.decline_delete_ask(&r.admin, a.id, None, &no_limits());
    assert_eq!(no.unwrap().state, S::Declined);
}

#[tokio::test]
async fn an_entry_is_over_once_the_seasons_it_names_are_gone() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let anna = person(&r, "anna");
    for odd in [&[7][..], &[1, 9]] {
        assert!(wants(&r, &anna, show, odd).await.is_err(), "{odd:?}");
    }
    let a = wants(&r, &anna, show, &[2, 1, 1]).await.unwrap();
    assert_eq!(a.seasons(), [1, 2]);
    yes(&r, &r.admin, &a, |p| p.season == Some(1))
        .await
        .unwrap();
    assert_eq!(state(&r, &a), S::Open, "season 2 is still here");
    // Deleted from the page of the title, without a look at the entry.
    delete(&r, show, |p| p.season == Some(2)).await.unwrap();
    assert_eq!(state(&r, &a), S::Deleted);
    assert!(there(&paths[2]));
    // The whole show is more than one of its seasons.
    let b = wants(&r, &anna, show, &[3]).await.unwrap();
    let all = wants(&r, &person(&r, "ben"), show, &[]).await.unwrap();
    assert_eq!((b.id, all.seasons()), (all.id, vec![]));
}

/// Radarr does not know it: nothing can be deleted from here, and the entry is there all the same.
#[tokio::test]
async fn a_title_without_a_service_can_be_asked_for_and_ticked_off() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    let a = wants(&r, &person(&r, "anna"), film, &[]).await.unwrap();
    // As released the engine does not offer it: an administrator does it by hand.
    let there_is = r.svc.delete_offered(&r.admin, film, &no_limits()).await;
    assert_eq!(there_is, Ok(false));
    // While the film is there nobody is told that it was deleted, whatever somebody ticks.
    let no = r.svc.delete_ask_done(&r.admin, a.id, &no_limits());
    assert!(
        matches!(&no, Err(EngineError::Conflict { code, .. }) if *code == "still_there"),
        "{no:?}"
    );
    assert_eq!(state(&r, &a), S::Open);
    assert!(there(&path), "the engine touches nothing");
    std::fs::remove_file(&path).unwrap();
    let done = r.svc.delete_ask_done(&r.admin, a.id, &no_limits()).unwrap();
    assert_eq!(done.state, S::Deleted);
}

/// Neither Radarr nor Sonarr has it. Were the engine's own way open, it deletes the file itself, after a yes to the list, and only then says so.
#[tokio::test]
async fn a_title_without_a_service_is_deleted_by_the_engine_after_the_list_was_confirmed() {
    let mut r = rig();
    r.svc = r.svc.clone().with_own_way(true);
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    // A film of another title and notes of one's own in the same folder.
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    let other = d.file(&r, other, "Film (1999)/Holiday.mkv", 1280);
    let notes = d.root.join("Film (1999)/notes.txt");
    std::fs::write(&notes, "x").unwrap();
    let a = wants(&r, &person(&r, "anna"), film, &[]).await.unwrap();
    let there_is = r.svc.delete_offered(&r.admin, film, &no_limits()).await;
    assert_eq!(there_is, Ok(true));
    assert!(there(&path) && state(&r, &a) == S::Open);
    delete(&r, film, |_| true).await.unwrap();
    assert!(
        !there(&path) && there(&other) && notes.exists(),
        "only the file of the list"
    );
    assert_eq!(state(&r, &a), S::Deleted);
}

/// A version that may not delete takes no wishes either.
#[tokio::test]
async fn a_version_that_deletes_nothing_has_none_of_this() {
    let r = rig();
    let (_d, film, _path) = plain_film(&r);
    let svc = r.svc.clone().with_released(SHUT);
    assert!(r.svc.takes_delete_asks() && !svc.takes_delete_asks());
    let n = NewDeleteAsk {
        item: film,
        seasons: vec![],
        reason: None,
    };
    let no = svc.ask_to_delete(&r.admin, n, &no_limits()).await;
    assert!(is(&no.unwrap_err(), &EngineError::NotFound));
}
