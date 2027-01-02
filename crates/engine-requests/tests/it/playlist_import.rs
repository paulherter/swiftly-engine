//! A playlist from a file, the whole way: made, sorted, filled up, asked for. The library, the music and MusicBrainz are
//! invented; the database is a real one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    AlbumFut, CatalogAnswer, MusicAlbumInfo, MusicQuotaDefaults, MusicRequestFilter,
    MusicRequestPerm, MusicRequestRepo, MusicRights, MusicTrackHit,
};
use engine_domain::playlist_import::{GroupState, Held, SongFinder, SongState};
use engine_domain::requests::RequestState;
use engine_domain::{
    Confidence, DirRef, EngineError, FileKind, FileUpsert, Id, ItemKind, ItemRepo, ItemUpsert,
    ParentRef, PlaylistRepo,
};
use engine_requests::playlist_import::{NewImport, Pick, PlaylistImports, Step};
use engine_requests::{Actor, ImportTrigger};

use crate::lidarr::{Rig, connect, later, rig, user};

struct NoInfo;
impl MusicAlbumInfo for NoInfo {
    fn tracks(&self, _: &str) -> AlbumFut<'_> {
        Box::pin(async { Ok(None) })
    }
}
struct NoScan;
impl ImportTrigger for NoScan {
    fn scan(&self, _: PathBuf) {}
}

/// Knows every song but those called "Unbekannt"; its numbers come from the title.
#[derive(Default)]
struct Finder {
    asked: Mutex<Vec<String>>,
    down: Mutex<bool>,
}

fn number(title: &str) -> String {
    let n: u64 = title
        .bytes()
        .fold(7, |a, b| (a * 31 + u64::from(b)) % 1_000_000_007);
    format!("aaaaaaaa-0000-4000-8000-{n:012}")
}

impl SongFinder for Finder {
    fn by_isrc(&self, _: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn by_name(&self, artist: &str, title: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        let hit = |artist: &str, title: &str| MusicTrackHit {
            mbid: number(title),
            title: title.into(),
            artist: Some(artist.into()),
            artist_mbid: None,
            album_mbid: None,
            album_title: None,
            duration_ms: None,
            cover_url: None,
        };
        self.asked.lock().unwrap().push(title.into());
        // The first one is somebody else's.
        let l = if title == "Unbekannt" {
            vec![hit("Andere", title)]
        } else {
            vec![hit("Andere", "x"), hit(artist, title)]
        };
        let down = *self.down.lock().unwrap();
        Box::pin(async move {
            if down {
                return Err(EngineError::Busy {
                    retry_after: std::time::Duration::from_secs(1),
                });
            }
            Ok(l)
        })
    }
}

struct Test {
    r: Rig,
    finder: Arc<Finder>,
    lists: PlaylistImports,
}

fn all(_: Id, ids: &[Id]) -> engine_domain::Result<HashSet<Id>> {
    Ok(ids.iter().copied().collect())
}

fn test() -> Test {
    let mut r = rig();
    user(&r, 1);
    r.music = r
        .music
        .clone()
        .with_songs(Arc::new(NoInfo), Arc::new(NoScan));
    connect(&r);
    let finder = Arc::new(Finder::default());
    let lists = service(&r, &finder);
    Test { r, finder, lists }
}

fn service(r: &Rig, finder: &Arc<Finder>) -> PlaylistImports {
    let c = Arc::clone(&r.clock);
    PlaylistImports::new(
        Arc::new(r.store.clone()),
        r.music.clone(),
        Some(Arc::clone(finder) as _),
        Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst)),
    )
}

/// A track of "Band" in the library.
fn here(r: &Rig, title: &str) {
    let up = |kind, title: &str, key: String, parent, files| ItemUpsert {
        library: r.lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{key}-lk"),
        content_key: format!("{key}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files,
    };
    let file = FileUpsert {
        dir: DirRef {
            library: r.lib,
            abs_path: "/media/music/Band/Album".into(),
        },
        name: format!("{title}.flac"),
        size: 10,
        mtime_ns: 20,
        created_ms: None,
        inode: None,
        kind: FileKind::Audio,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    };
    r.store
        .upsert_batch(vec![
            up(ItemKind::Artist, "Band", "artist".into(), None, vec![]),
            up(
                ItemKind::Album,
                "Album",
                "album".into(),
                Some(ParentRef::InBatch(0)),
                vec![],
            ),
            up(
                ItemKind::Track,
                title,
                title.into(),
                Some(ParentRef::InBatch(1)),
                vec![file],
            ),
        ])
        .unwrap();
}

fn file(titles: &[&str]) -> String {
    let rows: String = titles.iter().map(|t| format!("{t},Band\n")).collect();
    format!("Track Name,Artist Name(s)\n{rows}")
}

impl Test {
    fn bring(&self, who: &Actor, titles: &[&str], into: Option<Id>) -> (Id, u32, u32) {
        let n = NewImport {
            text: file(titles),
            file: "Meine_Liste.csv".into(),
            list: 0,
            name: "Meine Liste".into(),
            picks: [].into(),
            into,
        };
        let i = self.lists.import(who.id, n, &all).unwrap();
        (i.playlist, i.found, i.missing)
    }

    /// The playlist as the web shows it; what is missing in brackets.
    fn shown(&self, who: &Actor, list: Id) -> String {
        let entries = self.r.store.entries(list).unwrap();
        // For everybody else there are only real songs, numbered without a gap.
        assert!(
            entries
                .iter()
                .enumerate()
                .all(|(i, e)| e.pos as usize == i && e.item.is_some())
        );
        assert_eq!(
            self.r.store.playlist(list).unwrap().unwrap().entry_count as usize,
            entries.len()
        );
        let missing = self
            .lists
            .missing(who.id, list)
            .unwrap()
            .map_or(Vec::new(), |m| m.1);
        let mut out = Vec::new();
        for at in 0..=entries.len() {
            out.extend(
                missing
                    .iter()
                    .filter(|m| m.gap as usize == at)
                    .map(|m| format!("[{}]", m.song.title)),
            );
            out.extend(entries.get(at).map(|e| {
                ItemRepo::by_id(&self.r.store, e.item.unwrap())
                    .unwrap()
                    .unwrap()
                    .title
            }));
        }
        assert_eq!(
            out.len(),
            entries.len() + missing.len(),
            "every missing song has a place"
        );
        out.join(" ")
    }

    fn entry(&self, list: Id, at: usize) -> Id {
        self.r.store.entries(list).unwrap()[at].id
    }

    /// Steps until there is nothing more to do now.
    async fn run(&self) -> Step {
        for _ in 0..100 {
            match self.lists.step(&all).await.unwrap() {
                Step::Did => {}
                s => return s,
            }
        }
        panic!("it never ends");
    }

    fn requests(&self) -> Vec<(String, RequestState)> {
        let l = self
            .r
            .store
            .list(&MusicRequestFilter {
                limit: 200,
                ..Default::default()
            })
            .unwrap();
        l.into_iter().map(|r| (r.title, r.state)).collect()
    }
}

#[tokio::test]
async fn missing_songs_keep_their_place_through_every_change() {
    let t = test();
    ["A", "C", "E"].iter().for_each(|s| here(&t.r, s));
    let me = t.r.admin;
    let (list, found, missing) = t.bring(&me, &["1", "A", "2", "3", "C", "E", "4"], None);
    assert_eq!((found, missing), (3, 4));
    assert_eq!(t.shown(&me, list), "[1] A [2] [3] C E [4]");
    let pl: &dyn PlaylistRepo = &t.r.store;
    // To the front, to the end, out, and something new in the middle and at the end.
    pl.move_entry(list, t.entry(list, 2), 0, 5).unwrap();
    assert_eq!(t.shown(&me, list), "[1] E A [2] [3] C [4]");
    pl.move_entry(list, t.entry(list, 0), 2, 5).unwrap();
    assert_eq!(t.shown(&me, list), "[1] A [2] [3] C [4] E");
    let c = t.r.store.entries(list).unwrap()[1].clone();
    pl.remove_entries(list, &[t.entry(list, 0), c.id], 6)
        .unwrap();
    assert_eq!(t.shown(&me, list), "[1] [2] [3] [4] E");
    let row = ItemRepo::by_id(&t.r.store, c.item.unwrap())
        .unwrap()
        .unwrap();
    let new = || {
        vec![engine_domain::NewEntry {
            item: row.id,
            content_key: row.content_key.clone(),
        }]
    };
    pl.add_entries(list, new(), None, 7).unwrap();
    pl.add_entries(list, new(), Some(0), 7).unwrap();
    assert_eq!(t.shown(&me, list), "[1] [2] [3] [4] C E C");
    // They arrive by any way, in any order, and take their own place.
    here(&t.r, "3");
    assert_eq!(t.lists.take_in(&all).unwrap(), 1);
    assert_eq!(t.shown(&me, list), "[1] [2] 3 [4] C E C");
    here(&t.r, "1");
    here(&t.r, "4");
    // Whoever may not see it does not get it.
    assert_eq!(t.lists.take_in(&|_, _| Ok(HashSet::new())).unwrap(), 0);
    assert_eq!(t.lists.take_in(&all).unwrap(), 2);
    assert_eq!(t.shown(&me, list), "1 [2] 3 4 C E C");
    // Somebody takes one out.
    let two = t.lists.missing(me.id, list).unwrap().unwrap().1[0].id;
    assert!(matches!(
        t.lists.drop_missing(user(&t.r, 9).id, list, &[two]),
        Err(EngineError::NotFound)
    ));
    t.lists.drop_missing(me.id, list, &[two]).unwrap();
    assert_eq!(t.shown(&me, list), "1 3 4 C E C");
}

#[tokio::test]
async fn the_same_file_again_adds_what_is_new() {
    let t = test();
    ["A", "B", "C"].iter().for_each(|s| here(&t.r, s));
    let me = t.r.admin;
    let (list, ..) = t.bring(&me, &["A", "1", "B", "C"], None);
    PlaylistRepo::remove_entries(&t.r.store, list, &[t.entry(list, 1)], 5).unwrap();
    here(&t.r, "N");
    let later = ["N", "A", "1", "2", "B", "C", "1"];
    let p = t
        .lists
        .preview(me.id, &file(&later), "Meine_Liste (1).csv", 0, &all)
        .unwrap();
    let b = p.before.expect("known again");
    assert_eq!(
        (b.playlist, b.found, b.missing, p.total, p.found),
        (list, 1, 2, 7, 4)
    );
    assert_eq!(t.bring(&me, &later, Some(list)), (list, 1, 2));
    // New ones where the file has them; what was taken out stays out; the second "1" is a song of its own.
    assert_eq!(t.shown(&me, list), "N A [1] [2] C [1]");
    assert_eq!(t.bring(&me, &later, Some(list)), (list, 0, 0));
    // Another list, and the list of somebody else, are no update.
    let other = t
        .lists
        .preview(me.id, &file(&["X", "Y"]), "Meine_Liste.csv", 0, &all)
        .unwrap();
    assert!(other.before.is_none());
    let you = user(&t.r, 9);
    assert!(
        t.lists
            .preview(you.id, &file(&later), "Meine_Liste.csv", 0, &all)
            .unwrap()
            .before
            .is_none()
    );
    assert!(t.lists.missing(you.id, list).unwrap().is_none());
}

#[tokio::test]
async fn what_is_uncertain_is_decided_by_a_person() {
    let t = test();
    ["A - From \"Film\"", "B"]
        .iter()
        .for_each(|s| here(&t.r, s));
    let me = t.r.admin;
    let text = file(&["A", "B"]);
    let p = t.lists.preview(me.id, &text, "x.csv", 0, &all).unwrap();
    assert_eq!((p.found, p.missing, p.uncertain.len()), (1, 0, 1));
    let (at, track) = (p.uncertain[0].index, p.uncertain[0].options[0].id);
    for (pick, want) in [
        (None, "[A] B"),
        (Some(Pick::Missing), "[A] B"),
        (Some(Pick::Out), "B"),
        (Some(Pick::Track(Id::from_bytes([9; 16]))), "[A] B"),
        (Some(Pick::Track(track)), "A - From \"Film\" B"),
    ] {
        let n = NewImport {
            text: text.clone(),
            file: "x.csv".into(),
            list: 0,
            name: " Name ".into(),
            picks: pick.map(|p| (at, p)).into_iter().collect(),
            into: None,
        };
        let i = t.lists.import(me.id, n, &all).unwrap();
        assert_eq!(t.shown(&me, i.playlist), want);
    }
}

#[tokio::test]
async fn all_missing_songs_are_asked_for_gently_and_as_one() {
    let t = test();
    let me = t.r.admin;
    let titles: Vec<String> = (0..25)
        .map(|n| format!("Song {n}"))
        .chain(["Unbekannt".to_owned()])
        .collect();
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let (list, ..) = t.bring(&me, &titles, None);
    assert_eq!(t.run().await, Step::Idle, "nobody asked");
    let g = t.lists.ask(&me, list).unwrap();
    assert_eq!(
        (g.group, g.counts.total, g.counts.waiting),
        (GroupState::Running, 26, 26)
    );
    // Ten at once, then there is no room.
    assert!(matches!(t.run().await, Step::Wait(_)));
    assert_eq!(t.requests().len(), 10);
    assert_eq!(t.finder.asked.lock().unwrap().len(), 10);
    // They are no lines of their own.
    let single = MusicRequestFilter {
        limit: 200,
        no_groups: true,
        ..Default::default()
    };
    assert!(t.r.store.list(&single).unwrap().is_empty());
    assert_eq!(t.lists.groups(&me).unwrap().len(), 1);
    // The server starts anew, and what hangs does not hold up the others for ever.
    later(&t.r, 16 * 60_000);
    let again = Test {
        lists: service(&t.r, &t.finder),
        finder: Arc::clone(&t.finder),
        r: t.r,
    };
    assert!(matches!(again.run().await, Step::Wait(_)));
    assert_eq!(again.requests().len(), 20);
    later(&again.r, 16 * 60_000);
    assert_eq!(again.run().await, Step::Idle);
    let c = again.lists.groups(&me).unwrap()[0].counts;
    assert_eq!((c.coming, c.unknown, c.waiting, c.here), (25, 1, 0, 0));
    assert_eq!(
        again.finder.asked.lock().unwrap().len(),
        26,
        "nothing is looked up twice"
    );
    here(&again.r, "Song 3");
    assert_eq!(again.lists.take_in(&all).unwrap(), 1);
    // It came another way: nothing loads it a second time.
    again.lists.let_go().await.unwrap();
    assert!(again.requests().iter().all(|r| r.0 != "Song 3"));
    // Taken back: what came stays, the rest is gone and can be asked for again.
    let g = again.lists.groups(&me).unwrap().remove(0);
    assert_eq!(g.counts.here, 1);
    again.lists.cancel(&me, g.id).await.unwrap();
    assert!(again.lists.groups(&me).unwrap().is_empty());
    assert!(
        again
            .requests()
            .iter()
            .all(|r| r.1 == RequestState::Available),
        "{:?}",
        again.requests()
    );
    let (_, songs) = again.lists.missing(me.id, list).unwrap().unwrap();
    assert!(
        songs
            .iter()
            .all(|s| s.state == SongState::Missing || s.request_state.is_none())
    );
    assert_eq!(songs.len(), 25);
    assert_eq!(again.lists.ask(&me, list).unwrap().counts.waiting, 25);
}

#[tokio::test]
async fn a_person_waits_for_a_yes_and_for_the_limit() {
    let t = test();
    let (boss, me, you) = (t.r.admin, user(&t.r, 5), user(&t.r, 6));
    t.r.music
        .set_quota_defaults(
            &boss,
            MusicQuotaDefaults {
                albums: Some(3),
                days: 7,
            },
        )
        .unwrap();
    let (list, ..) = t.bring(&me, &["1", "2", "3", "4", "5"], None);
    let g = t.lists.ask(&me, list).unwrap();
    assert_eq!(g.group, GroupState::Pending);
    assert_eq!(t.run().await, Step::Idle);
    assert!(t.requests().is_empty(), "nothing goes out before the yes");
    assert!(matches!(
        t.lists.approve(&me, g.id, None),
        Err(EngineError::Forbidden)
    ));
    // Who may see the requests of others may still not touch them, and who may not does not know of them.
    assert!(matches!(
        t.lists.approve(&you, g.id, None),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        t.lists.cancel(&you, g.id).await,
        Err(EngineError::Forbidden)
    ));
    let perm = MusicRights::default().perm.without(MusicRequestPerm::VIEW);
    t.r.music
        .set_rights(
            &boss,
            Some(you.id),
            &MusicRights {
                perm,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        t.lists.cancel(&you, g.id).await,
        Err(EngineError::NotFound)
    ));
    assert!(t.lists.groups(&you).unwrap().is_empty());
    assert!(matches!(
        t.lists.ask(&you, list),
        Err(EngineError::NotFound)
    ));
    t.lists.approve(&boss, g.id, None).unwrap();
    assert!(matches!(t.run().await, Step::Wait(_)));
    assert_eq!(
        t.requests(),
        ["3", "2", "1"].map(|s| (s.to_owned(), RequestState::Approved))
    );
    let g = t.lists.group(&me, g.id).unwrap();
    assert_eq!((g.held, g.counts.waiting), (Some(Held::Limit), 2));
    // A week later there is room again.
    later(&t.r, 8 * 86_400_000);
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(t.requests().len(), 5);
    assert_eq!(t.lists.group(&me, g.id).unwrap().held, None);
    // No: nothing of it goes out.
    let (list, ..) = t.bring(&you, &["6"], None);
    let g = t.lists.ask(&you, list).unwrap();
    t.lists.decline(&boss, g.id).unwrap();
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(
        t.lists.group(&you, g.id).unwrap().group,
        GroupState::Declined
    );
    // Without the right there is nothing to ask with.
    let none = MusicRights {
        perm: MusicRights::default()
            .perm
            .without(MusicRequestPerm::REQUEST),
        ..Default::default()
    };
    t.r.music.set_rights(&boss, Some(you.id), &none).unwrap();
    assert!(!t.lists.may_ask(&you));
    assert!(matches!(
        t.lists.ask(&you, list),
        Err(EngineError::Forbidden)
    ));
}

/// A large library fits, and what one person brings in stays within bounds; others notice nothing of it.
#[tokio::test]
async fn the_imports_of_a_person_have_a_limit() {
    let t = test();
    let (me, you) = (user(&t.r, 5), user(&t.r, 6));
    let titles = |from: usize, n: usize| -> Vec<String> {
        (from..from + n).map(|i| format!("Lied {i}")).collect()
    };
    let bring = |who: &Actor, l: &[String], into: Option<Id>| {
        let l: Vec<&str> = l.iter().map(String::as_str).collect();
        let n = NewImport {
            text: file(&l),
            file: "x.csv".into(),
            list: 0,
            name: "Liste".into(),
            picks: [].into(),
            into,
        };
        t.lists.import(who.id, n, &all)
    };
    let full = |r: engine_domain::Result<_>| {
        let Err(EngineError::Refused { code, message, .. }) = r.map(|_| ()) else {
            panic!("it was taken");
        };
        assert_eq!(code, "playlist_imports_full");
        assert!(message.contains("Lösche"), "{message}");
    };
    let liked = bring(&me, &titles(0, 10_000), None).unwrap();
    assert_eq!(liked.missing, 10_000, "the liked songs of a collector");
    let big = bring(&me, &titles(0, 20_000), None).unwrap();
    bring(&me, &titles(0, 19_990), None).unwrap();
    full(bring(&me, &titles(0, 20), None));
    full(bring(&me, &titles(0, 10_011), Some(liked.playlist)));
    let lists = || PlaylistRepo::playlists_of(&t.r.store, me.id).unwrap().len();
    assert_eq!(lists(), 3, "nothing of a refused one stays");
    // The same file again brings nothing new and is no error.
    let same = bring(&me, &titles(0, 10_000), Some(liked.playlist)).unwrap();
    assert_eq!((same.found, same.missing), (0, 0));
    bring(&you, &titles(0, 20), None).unwrap();
    PlaylistRepo::delete_playlist(&t.r.store, big.playlist).unwrap();
    bring(&me, &titles(0, 20), None).unwrap();
}

/// A yes is for the songs it was given for: what comes later waits for its own, and holds up nothing.
#[tokio::test]
async fn songs_that_come_after_the_yes_need_their_own() {
    let t = test();
    let (boss, me) = (t.r.admin, user(&t.r, 5));
    let sent = |t: &Test| {
        let mut l: Vec<String> = t.requests().into_iter().map(|r| r.0).collect();
        l.sort();
        l.join(" ")
    };
    let (list, ..) = t.bring(&me, &["1", "2", "3"], None);
    let g = t.lists.ask(&me, list).unwrap();
    t.lists.approve(&boss, g.id, None).unwrap();
    assert_eq!(t.lists.step(&all).await.unwrap(), Step::Did);
    assert_eq!(sent(&t), "1");
    // Two more while the first ones are still on their way.
    t.bring(&me, &["1", "2", "3", "4", "5"], Some(list));
    let g = t.lists.ask(&me, list).unwrap();
    assert_eq!(g.group, GroupState::Pending);
    assert_eq!((g.counts.waiting, g.counts.undecided), (4, 2));
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(
        sent(&t),
        "1 2 3",
        "what was approved goes on, the rest waits"
    );
    // No to the new ones: the old ones stay as they are.
    let g = t.lists.decline(&boss, g.id).unwrap();
    assert_eq!(g.group, GroupState::Declined);
    assert_eq!((g.counts.coming, g.counts.waiting), (3, 0));
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(sent(&t), "1 2 3");
    // Asked again and a yes this time.
    let g = t.lists.ask(&me, list).unwrap();
    assert_eq!((g.group, g.counts.undecided), (GroupState::Pending, 2));
    t.lists.approve(&boss, g.id, None).unwrap();
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(sent(&t), "1 2 3 4 5");
}

/// Songs that are added between the look and the yes are not in it.
#[tokio::test]
async fn a_yes_is_for_what_was_seen() {
    let t = test();
    let (boss, me) = (t.r.admin, user(&t.r, 5));
    let (list, ..) = t.bring(&me, &["1", "2", "3"], None);
    let seen = t.lists.ask(&me, list).unwrap();
    t.bring(&me, &["1", "2", "3", "4", "5"], Some(list));
    let now = t.lists.ask(&me, list).unwrap();
    let r = t.lists.approve(&boss, seen.id, seen.asked_at);
    let Err(EngineError::Conflict { code, .. }) = r else {
        panic!("{r:?}");
    };
    assert_eq!(code, "playlist_request_changed");
    let g = t.lists.group(&boss, seen.id).unwrap();
    assert_eq!((g.group, g.counts.undecided), (GroupState::Pending, 5));
    let g = t.lists.approve(&boss, seen.id, now.asked_at).unwrap();
    assert_eq!((g.group, g.counts.undecided), (GroupState::Running, 0));
}

#[tokio::test]
async fn trouble_outside_loses_nothing() {
    let t = test();
    let me = t.r.admin;
    let (list, ..) = t.bring(&me, &["1", "2"], None);
    t.lists.ask(&me, list).unwrap();
    *t.finder.down.lock().unwrap() = true;
    for _ in 0..20 {
        assert!(matches!(t.lists.step(&all).await.unwrap(), Step::Wait(_)));
    }
    assert_eq!(t.lists.groups(&me).unwrap()[0].counts.waiting, 2);
    *t.finder.down.lock().unwrap() = false;
    // Lidarr is taken away: it waits and says so.
    t.r.music.lidarr_delete(&me).unwrap();
    assert!(matches!(t.run().await, Step::Wait(_)));
    assert_eq!(t.lists.groups(&me).unwrap()[0].held, Some(Held::Service));
    connect(&t.r);
    assert_eq!(t.run().await, Step::Idle);
    assert_eq!(t.requests().len(), 2);
    // The playlist is deleted: its requests stay one line.
    PlaylistRepo::delete_playlist(&t.r.store, list).unwrap();
    assert_eq!(t.run().await, Step::Idle);
    let g = t.lists.groups(&me).unwrap();
    assert_eq!(
        (g.len(), g[0].playlist, g[0].name.as_str()),
        (1, None, "Meine Liste")
    );
}
