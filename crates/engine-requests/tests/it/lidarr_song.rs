//! One song is asked for as its single, and what comes is a file of the album, of a sampler, of another version: which file
//! is taken, what is never touched, and what the request says.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_domain::music_requests::{MusicAvailabilityRepo, MusicRequestKind};
use engine_domain::requests::RequestState;
use engine_domain::{
    Confidence, DirRef, FileKind, FileUpsert, Id, ItemKind, ItemRepo, ItemUpsert, Numbers,
    ParentRef,
};
use engine_requests::arr::ArrError;
use engine_requests::lidarr::{LidarrProgress, Queued, TakeSong};
use engine_requests::song::{SongFile, SongSlot, SongWanted};
use engine_requests::{LidarrApi, LidarrClient, NewMusicRequest};
use serde_json::{Value, json};
use swiftly_net::{Method, MockTransport, Url};

use crate::lidarr::{ALBUM, Rig, connect, later, request, rig, said};

const RECORDING: &str = "6a8b1dca-34e6-4a6e-b5d0-7d3b1c2f0a11";
/// Two looks at the same download are so far apart.
const NEXT_LOOK: i64 = 11 * 60_000;

fn single() -> SongWanted {
    SongWanted {
        artist: 8,
        album: 7,
        title: "OK".into(),
        artist_name: "Radiohead".into(),
        slots: vec![SongSlot {
            release: 70,
            track: 700,
            title: "OK".into(),
            length_ms: 178_000,
            recording: Some(RECORDING.into()),
            songs: 1,
            chosen: true,
            there: false,
            begun: false,
        }],
    }
}

fn file(title: &str, album: &str, length_ms: u64) -> SongFile {
    SongFile {
        path: format!("/downloads/x/{title}.mp3"),
        title: title.into(),
        artist: "Radiohead".into(),
        album: album.into(),
        length_ms,
        quality: json!({"quality": {"id": 4}}),
        ..SongFile::default()
    }
}

fn waiting() -> Queued {
    Queued {
        artist: 8,
        album: 7,
        row: 31,
        download: "OURS".into(),
        name: "Radiohead-OK-WEB-2019-GRP".into(),
        stuck: Some("Not an upgrade for existing album file(s) Has missing tracks".into()),
    }
}

/// The single is asked for, and Lidarr did not take what came.
/// The single under its own name.
fn ask_for_ok(r: &Rig) -> Id {
    let new = NewMusicRequest {
        kind: MusicRequestKind::Album,
        mbid: ALBUM.into(),
        title: "OK".into(),
        artist: None,
    };
    r.music.create(&r.admin, new).unwrap().id
}

async fn refused(r: &Rig, files: Vec<SongFile>) -> Id {
    connect(r);
    let id = request(r, MusicRequestKind::Album, ALBUM);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.single = Some(single());
        c.loaded = files;
        c.grabs = Some(vec!["OURS".into()]);
        c.queue = Some(vec![waiting()]);
    }
    r.music.lidarr_run().await.unwrap();
    id
}

/// A song in the library: `/media/music/Radiohead/<dir>/<title>.mp3` on the album `album`.
fn put(r: &Rig, dir: &str, title: &str, album: &str, number: u32) {
    let up = |kind, title: &str, parent, files, numbers| ItemUpsert {
        library: r.lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}-{title}-lk"),
        content_key: format!("{kind:?}-{title}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files,
    };
    let f = FileUpsert {
        dir: DirRef {
            library: r.lib,
            abs_path: PathBuf::from(format!("/media/music/Radiohead/{dir}")),
        },
        name: format!("{title}.mp3"),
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
    let numbers = Some(Numbers {
        season: Some(1),
        episode: Some(number),
        ..Numbers::default()
    });
    r.store
        .upsert_batch(vec![
            up(ItemKind::Artist, "Radiohead", None, vec![], None),
            up(
                ItemKind::Album,
                album,
                Some(ParentRef::InBatch(0)),
                vec![],
                None,
            ),
            up(
                ItemKind::Track,
                title,
                Some(ParentRef::InBatch(1)),
                vec![f],
                numbers,
            ),
        ])
        .unwrap();
}

fn taken(r: &Rig) -> Vec<TakeSong> {
    r.lidarr.0.lock().unwrap().taken.clone()
}
fn turned(r: &Rig) -> Vec<(i64, bool)> {
    r.lidarr.0.lock().unwrap().turned.clone()
}
fn note(r: &Rig, id: Id) -> String {
    let (state, text) = said(r, id);
    assert_eq!(state, RequestState::Processing);
    text.unwrap_or_default()
}

#[tokio::test]
async fn a_file_of_the_album_becomes_the_song_that_was_asked_for() {
    let r = rig();
    let id = refused(
        &r,
        vec![
            file("Other", "OK Computer", 178_000),
            file("OK", "OK Computer", 178_600),
        ],
    )
    .await;
    let t = taken(&r);
    assert_eq!(t.len(), 1);
    assert_eq!(
        (
            t[0].artist,
            t[0].album,
            t[0].release,
            t[0].track,
            &*t[0].path,
            &*t[0].download
        ),
        (8, 7, 70, 700, "/downloads/x/OK.mp3", "OURS")
    );
    assert_eq!(t[0].quality, json!({"quality": {"id": 4}}));
    assert_eq!((note(&r, id), turned(&r)), (String::new(), vec![]));

    // Lidarr has it, the library not yet; then it has, on the album the file names.
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.queue = Some(vec![]);
        c.files = vec!["/music/Radiohead/single/OK.mp3".into()];
    }
    r.music.lidarr_run().await.unwrap();
    assert_eq!(note(&r, id), "");
    put(&r, "single", "OK", "OK Computer", 10);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));
    // The song is known by its number; the album did not become the single.
    assert!(r.store.track_in_library(RECORDING).unwrap());
    assert!(!r.store.album_in_library(ALBUM).unwrap());

    // Asked for once more it is there at once, and Lidarr hears nothing of it.
    let added = r.lidarr.0.lock().unwrap().added_albums.len();
    let again = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, again), (RequestState::Available, None));
    assert_eq!(r.lidarr.0.lock().unwrap().added_albums.len(), added);
}

#[tokio::test]
async fn a_single_that_is_nothing_else_still_gets_its_number() {
    let r = rig();
    let id = refused(&r, vec![file("OK", "OK", 178_000)]).await;
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.queue = Some(vec![]);
        c.files = vec!["/music/Radiohead/single/OK.mp3".into()];
    }
    let title = r.music.get(&r.admin, id).unwrap().title;
    put(&r, "single", "OK", &title, 1);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));
    assert!(r.store.album_in_library(ALBUM).unwrap());
}

#[tokio::test]
async fn another_version_or_length_is_not_taken_and_the_search_goes_on() {
    for (f, word) in [
        (
            file("OK (Live)", "OK Computer", 178_000),
            "Es kam nur eine andere Fassung.",
        ),
        (
            file("OK", "Live in Oslo", 178_000),
            "Es kam nur eine andere Fassung.",
        ),
        (
            file("OK", "OK Computer", 250_000),
            "Es kam nur eine Datei mit falscher Länge.",
        ),
        (
            file("Airbag", "OK Computer", 178_000),
            "Es kam nur ein anderer Song.",
        ),
        (
            file("OK", "OK Computer", 0),
            "Ob die gefundene Datei der richtige Song ist, war nicht sicher.",
        ),
    ] {
        let r = rig();
        let id = refused(&r, vec![f]).await;
        let text = format!("Die Suche hat nichts Passendes gefunden. {word}");
        assert_eq!(note(&r, id), text);
        assert!(taken(&r).is_empty(), "{word}");
        // Gone, never again, and looked for anew.
        assert_eq!(turned(&r), [(31, true)]);
        assert_eq!(r.lidarr.0.lock().unwrap().again, 1);
        // Nothing better comes: the reason stays, for everybody.
        r.lidarr.0.lock().unwrap().grabs = Some(vec![]);
        for _ in 0..3 {
            later(&r, NEXT_LOOK);
            r.music.lidarr_run().await.unwrap();
            assert_eq!(note(&r, id), text);
        }
        assert_eq!(
            r.lidarr.0.lock().unwrap().again,
            1,
            "no search at every look"
        );
    }
}

#[tokio::test]
async fn wrong_files_one_after_another_do_not_make_it_load_without_end() {
    let r = rig();
    let id = refused(&r, vec![file("OK (Live)", "x", 178_000)]).await;
    for n in 0..12 {
        {
            let mut c = r.lidarr.0.lock().unwrap();
            let mut q = waiting();
            q.download = format!("OURS{n}");
            c.queue = Some(vec![q]);
        }
        later(&r, 60_000);
        r.music.lidarr_run().await.unwrap();
    }
    assert_eq!(r.lidarr.0.lock().unwrap().again, 5);
    assert!(note(&r, id).contains("andere Fassung"));
}

#[tokio::test]
async fn a_song_that_is_there_already_is_not_brought_twice() {
    // Lidarr has it on the album; or only the library has it.
    for in_lidarr in [true, false] {
        let r = rig();
        put(&r, "OK Computer", "OK", "OK Computer", 4);
        if in_lidarr {
            let mut h = file("OK", "OK Computer", 178_000);
            h.path = "/music/Radiohead/OK Computer/OK.mp3".into();
            r.lidarr.0.lock().unwrap().held = vec![h];
        } else {
            r.store
                .db()
                .write_blocking(|tx| {
                    tx.conn()
                        .execute("INSERT INTO media_info(file_id, duration_ms) SELECT id, 178000 FROM file", [])
                        .map(|_| ())
                        .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
                })
                .unwrap();
        }
        let id = refused(&r, vec![file("OK", "OK Computer", 178_000)]).await;
        assert_eq!(said(&r, id), (RequestState::Available, None), "{in_lidarr}");
        assert!(taken(&r).is_empty());
        // The download is ours and nobody needs it; the release itself is not to blame.
        assert_eq!(turned(&r), [(31, false)]);
    }
}

#[tokio::test]
async fn a_song_that_is_there_before_the_request_is_done_without_a_search() {
    let r = rig();
    connect(&r);
    put(&r, "OK Computer", "OK", "OK Computer", 6);
    // Lidarr is still reading the single: nothing is searched meanwhile.
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.single = Some(SongWanted {
            slots: vec![],
            ..single()
        });
        let mut h = file("OK", "OK Computer", 178_000);
        h.path = "/music/Radiohead/OK Computer/OK.mp3".into();
        c.held = vec![h];
        c.queue = Some(vec![]);
    }
    let id = ask_for_ok(&r);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(note(&r, id), "");
    {
        let mut c = r.lidarr.0.lock().unwrap();
        assert!(!c.added_albums[0].search);
        assert_eq!(c.again, 0);
        c.single = Some(single());
    }
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));
    for _ in 0..100 {
        if !r.lidarr.0.lock().unwrap().stops.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let c = r.lidarr.0.lock().unwrap();
    assert_eq!((c.again, c.taken.len()), (0, 0));
    // Lidarr would load it later on its own.
    assert!(c.stops[0].unwatch && c.stops[0].downloads.is_empty());
}

#[tokio::test]
async fn a_song_of_that_name_that_is_another_one_is_searched_for() {
    let r = rig();
    connect(&r);
    put(&r, "Live", "OK", "Live in Berlin", 6);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.single = Some(single());
        let mut h = file("OK", "Live in Berlin", 178_000);
        h.path = "/music/Radiohead/Live/OK.mp3".into();
        c.held = vec![h];
        c.queue = Some(vec![]);
    }
    let id = ask_for_ok(&r);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(note(&r, id), "");
    r.music.lidarr_run().await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().again, 1, "searched once");
}

/// What came waits, and Lidarr has `path` for the song already.
async fn place_taken(path: &str) -> (Rig, Id) {
    let r = rig();
    r.lidarr.0.lock().unwrap().at = Some((path.into(), RECORDING.into()));
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        let mut one = single();
        (one.slots[0].there, one.slots[0].begun) = (true, true);
        c.single = Some(one);
        c.loaded = vec![file("OK", "OK Computer", 178_000)];
        c.grabs = Some(vec!["OURS".into()]);
        c.queue = Some(vec![waiting()]);
        c.files = vec![path.into()];
    }
    r.music.lidarr_run().await.unwrap();
    (r, id)
}

#[tokio::test]
async fn a_place_that_is_taken_is_neither_filled_nor_searched_for() {
    let (r, id) = place_taken("/music/Radiohead/single/OK.mp3").await;
    assert!(taken(&r).is_empty() && turned(&r).is_empty());
    assert_eq!(
        (note(&r, id), r.lidarr.0.lock().unwrap().again),
        (String::new(), 0)
    );
    // The library reads it.
    put(&r, "single", "OK", "OK Computer", 10);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));

    let (r, id) = place_taken("/music/Radiohead/single/OK (Live).mp3").await;
    assert!(taken(&r).is_empty() && turned(&r).is_empty());
    assert_eq!(
        note(&r, id),
        "Der Download hakt: Lidarr hat eine andere Fassung einsortiert."
    );
}

#[tokio::test]
async fn a_song_the_library_has_yet_to_read_is_not_searched_for() {
    let r = rig();
    connect(&r);
    put(&r, "Live", "OK", "Live in Berlin", 6);
    {
        let mut one = single();
        one.slots[0].there = true;
        let mut c = r.lidarr.0.lock().unwrap();
        c.single = Some(one);
        c.queue = Some(vec![]);
    }
    ask_for_ok(&r);
    for (wait, searched) in [(0, 0), (60_000, 0), (NEXT_LOOK, 1)] {
        later(&r, wait);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(r.lidarr.0.lock().unwrap().again, searched, "{wait}");
    }
}

/// Lidarr is through with the single, and the library has read the live version; with `tagged` its album carries the number.
fn live_version_is_read(r: &Rig, tagged: bool) {
    put(r, "single", "OK (Live)", "OK", 1);
    if tagged {
        let path = [PathBuf::from("/media/music/Radiohead/single/OK (Live).mp3")];
        let kind = MusicRequestKind::Album;
        assert!(r.store.link_imported(&path, kind, ALBUM, 1).unwrap());
    }
    r.lidarr.0.lock().unwrap().album = Some(Some(LidarrProgress {
        id: 7,
        files: 1,
        tracks: 1,
    }));
}

#[tokio::test]
async fn a_request_that_was_given_up_does_not_end_with_another_version() {
    for tagged in [false, true] {
        let (r, id) = place_taken("/music/Radiohead/single/OK (Live).mp3").await;
        for _ in 0..16 {
            later(&r, 12 * 3_600_000);
            r.music.lidarr_run().await.unwrap();
            later(&r, 60_000);
            r.music.lidarr_run().await.unwrap();
        }
        let why = "Der Download hakt: Lidarr hat eine andere Fassung einsortiert.";
        let given_up = (RequestState::Failed, Some(why.to_owned()));
        assert_eq!(said(&r, id), given_up);
        live_version_is_read(&r, tagged);
        // Also in the rounds between two looks, in which Lidarr is not asked.
        for wait in [0, 30_000, NEXT_LOOK, 30_000, NEXT_LOOK] {
            later(&r, wait);
            r.music.lidarr_run().await.unwrap();
            assert_eq!(said(&r, id), given_up, "{tagged} {wait}");
        }
        assert!(!r.store.track_in_library(RECORDING).unwrap());

        // Asked for once more it is no different.
        r.music.retry(&r.admin, id).unwrap();
        r.music.lidarr_run().await.unwrap();
        later(&r, 30_000);
        r.music.lidarr_run().await.unwrap();
        assert!(note(&r, id).ends_with(why.split_once(": ").unwrap().1));
        // The song itself still ends it.
        put(&r, "OK Computer", "OK", "OK Computer", 4);
        r.lidarr.0.lock().unwrap().files = vec!["/music/Radiohead/OK Computer/OK.mp3".into()];
        later(&r, 30_000);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(said(&r, id), (RequestState::Available, None));
    }
}

#[tokio::test]
async fn another_version_does_not_end_a_request_while_lidarr_is_away() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().single = Some(single());
    let id = ask_for_ok(&r);
    r.music.lidarr_run().await.unwrap();
    live_version_is_read(&r, true);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.files = vec!["/music/Radiohead/single/OK (Live).mp3".into()];
        c.progress_error = true;
    }
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id).0, RequestState::Processing);
    r.lidarr.0.lock().unwrap().progress_error = false;
    later(&r, NEXT_LOOK);
    r.music.lidarr_run().await.unwrap();
    assert!(note(&r, id).ends_with("Lidarr hat eine andere Fassung einsortiert."));
}

#[tokio::test]
async fn another_version_beside_a_b_side_does_not_end_the_request() {
    let r = rig();
    connect(&r);
    let live = "/music/Radiohead/single/OK (Live).mp3";
    let id = ask_for_ok(&r);
    r.music.lidarr_run().await.unwrap();
    live_version_is_read(&r, false);
    put(&r, "single", "B Side", "OK", 2);
    {
        let mut one = single();
        (one.slots[0].there, one.slots[0].begun) = (true, true);
        let mut c = r.lidarr.0.lock().unwrap();
        c.single = Some(one);
        c.files = vec!["/music/Radiohead/single/B Side.mp3".into(), live.into()];
        c.at = Some((live.into(), RECORDING.into()));
    }
    r.music.lidarr_run().await.unwrap();
    assert!(note(&r, id).ends_with("Lidarr hat eine andere Fassung einsortiert."));
}

/// Lidarr itself puts a file in the place of the song (`dir`, `title`: what the library read).
async fn took_by_itself(dir: &str, title: &str) -> (Rig, Id) {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().single = Some(single());
    let id = ask_for_ok(&r);
    r.music.lidarr_run().await.unwrap();
    put(&r, dir, title, dir, 1);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.files = vec![format!("/music/Radiohead/{dir}/{title}.mp3")];
        c.album = Some(Some(LidarrProgress {
            id: 7,
            files: 1,
            tracks: 1,
        }));
    }
    r.music.lidarr_run().await.unwrap();
    (r, id)
}

#[tokio::test]
async fn another_version_lidarr_took_by_itself_does_not_end_the_request() {
    for (dir, title) in [("OK", "OK (live)"), ("Live in Berlin", "OK")] {
        let (r, id) = took_by_itself(dir, title).await;
        let said =
            "Die Suche hat nichts Passendes gefunden. Lidarr hat eine andere Fassung einsortiert.";
        assert_eq!(note(&r, id), said);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(note(&r, id), said, "it stays so");
        // Nothing is taken out of the library for it.
        assert!(taken(&r).is_empty() && turned(&r).is_empty());
    }
    let (r, id) = took_by_itself("OK Computer", "OK").await;
    assert_eq!(said(&r, id), (RequestState::Available, None));
}

#[tokio::test]
async fn another_version_that_stays_is_not_asked_about_at_every_round() {
    let (r, id) = took_by_itself("OK", "OK (live)").await;
    let asked = || r.lidarr.0.lock().unwrap().asked_song;
    let was = asked();
    for _ in 0..30 {
        later(&r, 30_000);
        r.music.lidarr_run().await.unwrap();
        assert!(note(&r, id).ends_with("eine andere Fassung einsortiert."));
    }
    assert_eq!(asked(), was);
    // The right one comes: noticed at once.
    put(&r, "OK Computer", "OK", "OK Computer", 4);
    r.lidarr.0.lock().unwrap().files = vec!["/music/Radiohead/OK Computer/OK.mp3".into()];
    later(&r, 30_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));
}

#[tokio::test]
async fn a_song_lidarr_takes_late_ends_the_request() {
    // It takes longer than anybody waits for it, or the call breaks off.
    for fails in [None, Some(ArrError::Network("reset".into()))] {
        let r = rig();
        {
            let mut c = r.lidarr.0.lock().unwrap();
            c.takes_none = true;
            c.take_fails = fails.clone();
        }
        let id = refused(&r, vec![file("OK", "OK Computer", 178_000)]).await;
        assert_eq!(taken(&r).len(), 1);
        // Later it is there, beside another song of the single.
        put(&r, "single", "OK", "OK Computer", 10);
        put(&r, "single", "B Side", "OK Computer", 11);
        {
            let mut c = r.lidarr.0.lock().unwrap();
            c.queue = Some(vec![]);
            let path = "/music/Radiohead/single/OK.mp3";
            c.files = vec!["/music/Radiohead/single/B Side.mp3".into(), path.into()];
            c.at = Some((path.into(), RECORDING.into()));
        }
        later(&r, 30_000);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(said(&r, id), (RequestState::Available, None), "{fails:?}");
        assert!(r.store.track_in_library(RECORDING).unwrap());
        assert!(!r.store.album_in_library(ALBUM).unwrap());
    }
}

#[tokio::test]
async fn another_version_that_is_there_is_not_the_song() {
    let r = rig();
    let mut h = file("OK (remix)", "OK Computer", 178_000);
    h.path = "/music/Radiohead/OK Computer/OK (remix).mp3".into();
    r.lidarr.0.lock().unwrap().held = vec![h];
    put(&r, "OK Computer", "OK (remix)", "OK Computer", 13);
    refused(&r, vec![file("OK", "OK Computer", 178_000)]).await;
    assert_eq!(taken(&r).len(), 1);
}

#[tokio::test]
async fn what_the_owner_loads_or_another_album_needs_stays() {
    for owner in [true, false] {
        let r = rig();
        connect(&r);
        let id = request(&r, MusicRequestKind::Album, ALBUM);
        {
            let mut c = r.lidarr.0.lock().unwrap();
            c.single = Some(single());
            c.loaded = vec![file("OK (Live)", "x", 178_000)];
            c.watched = owner;
            c.grabs = Some(vec![]);
            let other = Queued {
                album: 99,
                row: 32,
                ..waiting()
            };
            c.queue = Some(if owner {
                vec![waiting()]
            } else {
                vec![waiting(), other]
            });
        }
        r.music.lidarr_run().await.unwrap();
        assert_eq!(turned(&r), []);
        assert_eq!(
            note(&r, id),
            "Der Download hakt: Es kam nur eine andere Fassung."
        );
    }
}

#[tokio::test]
async fn an_album_lidarr_did_not_take_says_so_and_gives_up_in_time() {
    let r = rig();
    let id = refused(&r, vec![]).await;
    r.lidarr.0.lock().unwrap().single = None;
    later(&r, NEXT_LOOK);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        note(&r, id),
        "Der Download hakt: Not an upgrade for existing album file(s) Has missing tracks"
    );
    // Eight days, looked at now and then: a download nobody sorts is no sign of life.
    for _ in 0..16 {
        later(&r, 12 * 3_600_000);
        r.music.lidarr_run().await.unwrap();
        later(&r, 60_000);
        r.music.lidarr_run().await.unwrap();
    }
    let (state, text) = said(&r, id);
    assert_eq!(state, RequestState::Failed);
    assert!(text.unwrap().starts_with("Der Download hakt"));
}

#[tokio::test]
async fn a_file_that_is_still_unpacked_waits() {
    let r = rig();
    let mut f = file("OK", "OK Computer", 178_000);
    f.held_up = Some("File is still being unpacked".into());
    let id = refused(&r, vec![f]).await;
    assert!(taken(&r).is_empty() && turned(&r).is_empty());
    assert_eq!(
        note(&r, id),
        "Der Download hakt: File is still being unpacked"
    );
}

// ---- what goes over the line ----

fn client(t: MockTransport) -> LidarrClient<MockTransport> {
    LidarrClient::new(t, Url::parse("http://192.168.1.5:8686").unwrap(), "k")
}

/// As a real Lidarr 3.1.6 answered: beside the file of the download it names one that lies in the library.
const FILES: &str = r#"[
 {"path":"/data/usenet/x/10 7 rings.mp3","downloadId":"0EDE","additionalFile":false,"indexerFlags":0,"qualityWeight":21,
  "quality":{"quality":{"id":4,"name":"MP3-320"}},
  "rejections":[{"reason":"Not an upgrade for existing album file(s)","type":"permanent"},{"reason":"Has missing tracks","type":"permanent"}],
  "audioTags":{"title":"7 rings","artistTitle":"Ariana Grande","albumTitle":"thank u, next","duration":"00:02:58.0803000"}},
 {"path":"/data/media/Music/Ariana Grande/12 bored.flac","additionalFile":true,"indexerFlags":0,"qualityWeight":23,
  "quality":{"quality":{"id":6,"name":"FLAC"}},"rejections":[],
  "audioTags":{"title":"bored","artistTitle":"Ariana Grande","albumTitle":"thank u, next","duration":"00:03:10"}}]"#;

#[tokio::test]
async fn a_file_of_the_library_is_never_part_of_a_download() {
    let c = client(MockTransport::new().route("/manualimport", 200, FILES));
    let l = c.song_files("0ede").await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(
        (
            &*l[0].path,
            &*l[0].title,
            l[0].length_ms,
            l[0].weight,
            &l[0].held_up
        ),
        (
            "/data/usenet/x/10 7 rings.mp3",
            "7 rings",
            178_080,
            21,
            &None
        )
    );
}

#[tokio::test]
async fn a_download_that_waits_for_somebody_is_told_from_one_that_runs() {
    let row = |state: &str, status: &str| {
        json!({"id": 5, "artistId": 8, "albumId": 7, "title": "T", "downloadId": "D", "status": "completed",
            "trackedDownloadState": state, "trackedDownloadStatus": status,
            "statusMessages": [{"title": "One or more", "messages": []}, {"title": "f", "messages": ["Has missing tracks", "Has missing tracks"]}]})
    };
    for (state, status, waits) in [
        ("importFailed", "warning", true),
        ("importBlocked", "ok", true),
        ("importPending", "warning", true),
        ("importPending", "ok", false),
        ("importing", "ok", false),
        ("downloading", "warning", false),
        ("imported", "ok", false),
    ] {
        let body = json!({"records": [row(state, status)]}).to_string();
        let c = client(MockTransport::new().route("/queue", 200, &body));
        let q = c.queued().await.unwrap();
        let want = waits.then(|| "Has missing tracks".to_owned());
        assert_eq!((q[0].row, &q[0].stuck), (5, &want), "{state} {status}");
    }
}

#[tokio::test]
async fn taking_a_song_replaces_nothing() {
    let take = TakeSong {
        artist: 8,
        album: 7,
        release: 70,
        track: 700,
        download: "D".into(),
        path: "/x.mp3".into(),
        quality: json!({"quality": {"id": 4}}),
        flags: 0,
    };
    // Somebody was faster: nothing is told.
    let c = client(
        MockTransport::new()
            .route("/trackfile", 200, r#"[{"id":1,"path":"/a"}]"#)
            .route("/track", 200, r#"[{"id":700,"trackFileId":1}]"#),
    );
    assert!(c.take_song(&take).await.unwrap());
    assert!(
        c.transport()
            .requests()
            .iter()
            .all(|q| q.method == Method::Get)
    );
    // It has none, and gets none: that is said.
    let c = client(
        MockTransport::new()
            .route("/trackfile", 200, "[]")
            .route("/track", 200, r#"[{"id":700,"trackFileId":0}]"#)
            .route("/command/9", 200, r#"{"id":9,"status":"completed"}"#)
            .route("/command", 201, r#"{"id":9}"#),
    );
    assert!(!c.take_song(&take).await.unwrap());
    let all = c.transport().requests();
    let post = all.iter().find(|q| q.method == Method::Post).unwrap();
    let body: Value = serde_json::from_slice(post.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        (
            &body["name"],
            &body["replaceExistingFiles"],
            body["files"].as_array().unwrap().len()
        ),
        (&json!("ManualImport"), &json!(false), 1)
    );
    assert_eq!(body["files"][0]["trackIds"], json!([700]));
    assert_eq!(body["files"][0]["albumReleaseId"], json!(70));
}

/// A single with a B side; which of the two have a file.
fn with_b_side(song: i64, b: i64) -> String {
    json!([
        {"id": 700, "title": "OK", "duration": 178_000, "trackFileId": song, "hasFile": song > 0, "foreignRecordingId": RECORDING},
        {"id": 701, "title": "B Side", "duration": 200_000, "trackFileId": b, "hasFile": b > 0, "foreignRecordingId": "other"},
    ])
    .to_string()
}
const SINGLE: &str = r#"{"id":7,"title":"OK","albumType":"Single","artistId":8,"artist":{"artistName":"Radiohead"},
 "releases":[{"id":70,"trackCount":2,"monitored":true}]}"#;

fn take() -> TakeSong {
    TakeSong {
        artist: 8,
        album: 7,
        release: 70,
        track: 700,
        download: "D".into(),
        path: "/x.mp3".into(),
        quality: json!({"quality": {"id": 4}}),
        flags: 0,
    }
}

#[tokio::test]
async fn a_b_side_that_is_there_is_not_the_song() {
    let mock = || {
        MockTransport::new()
            .route("/album/7", 200, SINGLE)
            .route("/trackfile", 200, r#"[{"id":5,"path":"/a"}]"#)
            .route("/command/9", 200, r#"{"id":9,"status":"completed"}"#)
            .route("/command", 201, r#"{"id":9}"#)
    };
    for (after, got) in [(6, true), (0, false)] {
        let c = client(mock().route("/track", 200, &with_b_side(0, 5)).route(
            "/track",
            200,
            &with_b_side(after, 5),
        ));
        assert_eq!(c.take_song(&take()).await.unwrap(), got);
        let posts = c.transport().requests();
        assert_eq!(posts.iter().filter(|q| q.method == Method::Post).count(), 1);
    }
    let c = client(mock().route("/track", 200, &with_b_side(0, 5)));
    assert_eq!(c.song_there(7).await.unwrap(), None);
}

#[tokio::test]
async fn a_song_that_has_its_file_is_still_named() {
    let c = client(MockTransport::new().route("/album/7", 200, SINGLE).route(
        "/track",
        200,
        &with_b_side(5, 0),
    ));
    let w = c.song_wanted(7).await.unwrap().unwrap();
    assert_eq!(w.slots.len(), 1);
    assert_eq!((w.slots[0].track, w.slots[0].length_ms), (700, 178_000));
    assert!(w.slots[0].there && w.slots[0].begun);
    assert_eq!(c.song_there(7).await.unwrap().as_deref(), Some(RECORDING));
}

#[tokio::test]
async fn the_file_at_a_place_is_the_one_of_that_song() {
    let c = client(
        MockTransport::new()
            .route("/trackfile/5", 200, r#"{"id":5,"path":"/music/OK.mp3"}"#)
            .route("/track", 200, &with_b_side(5, 6)),
    );
    let there = Some(("/music/OK.mp3".to_owned(), RECORDING.to_owned()));
    assert_eq!(c.song_at(70, 700).await.unwrap(), there);
    let c = client(MockTransport::new().route("/track", 200, &with_b_side(0, 6)));
    assert_eq!(c.song_at(70, 700).await.unwrap(), None);
}
