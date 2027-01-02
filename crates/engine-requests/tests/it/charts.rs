//! A chart that stays in the library by itself: what is asked for, how much at once, and when nothing is.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::Ordering::SeqCst;

use engine_domain::music_requests::{
    CatalogAnswer, ChartRange, KnownBy, MusicArtistHit, MusicRequest, MusicRequestFilter,
    MusicRequestKind, MusicRequestRepo, OutPerson, OutSong, SongCatalog, SongRelease,
};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, NewUser, Policy, UserRepo};
use engine_requests::{Actor, ChartsInput, asked_by_charts};

use crate::lidarr::{Rig, connect, put_in_library, rig};

const DAY: i64 = 86_400_000;
const ROOMY: i64 = 500_000_000_000;

/// The chart as the source tells it; empty: it does not answer.
struct Chart(Vec<OutSong>);

impl SongCatalog for Chart {
    fn charts(&self, _: ChartRange) -> CatalogAnswer<'_, Vec<OutSong>> {
        Box::pin(async {
            if self.0.is_empty() {
                return Err(EngineError::Busy {
                    retry_after: std::time::Duration::from_secs(5),
                });
            }
            Ok(self.0.clone())
        })
    }
    fn popular(&self, _: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        unreachable!()
    }
    fn similar(&self, _: &str) -> CatalogAnswer<'_, Vec<MusicArtistHit>> {
        unreachable!()
    }
    fn find(&self, _: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        unreachable!()
    }
    fn song(&self, _: &str) -> CatalogAnswer<'_, Option<OutSong>> {
        unreachable!()
    }
    fn person(&self, _: &str, _: KnownBy) -> CatalogAnswer<'_, Option<String>> {
        unreachable!()
    }
}

fn song(n: usize, kind: &str) -> OutSong {
    OutSong {
        mbid: format!("aaaaaaaa-0000-4000-8000-{n:012}"),
        title: format!("Song {n}"),
        artists: vec![OutPerson {
            mbid: None,
            name: format!("Artist {n}"),
        }],
        duration_ms: Some(200_000),
        on: Some(SongRelease {
            mbid: format!("bbbbbbbb-0000-4000-8000-{n:012}"),
            title: format!("Release {n}"),
            primary_type: Some(kind.into()),
            year: None,
            grade: 0,
        }),
        also: vec![],
        album: None,
        cover: None,
    }
}

fn chart(n: usize) -> Chart {
    Chart((0..n).map(|i| song(i, "Single")).collect())
}

fn ready() -> (Rig, Actor) {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().free = Some(ROOMY);
    let boss = UserRepo::create(
        &r.store,
        NewUser {
            name: "boss".into(),
            password_hash: None,
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    let admin = Actor {
        id: boss.id,
        admin: true,
    };
    (r, admin)
}

fn wish(count: usize) -> ChartsInput {
    ChartsInput {
        range: Some(ChartRange::Week),
        count,
        quality_profile_id: Some(7),
    }
}

fn rows(r: &Rig) -> Vec<MusicRequest> {
    let all = MusicRequestFilter {
        limit: 200,
        ..Default::default()
    };
    MusicRequestRepo::list(&r.store, &all).unwrap()
}

#[tokio::test]
async fn nothing_is_asked_for_until_an_administrator_picks_a_chart() {
    let (r, admin) = ready();
    assert_eq!(r.music.charts_get(&admin).unwrap().wish.range, None);
    assert_eq!(r.music.charts_run(&chart(5)).await.unwrap(), 0);
    let kid = Actor {
        id: admin.id,
        admin: false,
    };
    assert!(matches!(
        r.music.charts_save(&kid, wish(25)),
        Err(EngineError::Forbidden)
    ));
    assert!(r.music.charts_save(&admin, wish(0)).is_err());
    assert!(r.music.charts_save(&admin, wish(51)).is_err());
    assert!(rows(&r).is_empty());
}

#[tokio::test]
async fn a_few_a_day_in_the_quality_of_the_chart_and_never_twice() {
    let (r, admin) = ready();
    r.music.charts_save(&admin, wish(12)).unwrap();
    assert_eq!(r.music.charts_run(&chart(30)).await.unwrap(), 10);
    assert_eq!(r.music.charts_run(&chart(30)).await.unwrap(), 0);
    let first = rows(&r);
    assert!(first.iter().all(|q| q.state == RequestState::Approved
        && q.kind == MusicRequestKind::Album
        && asked_by_charts(&r.store, q.id)));
    assert!(first.iter().any(|q| q.title == "Release 0"));

    r.music.dispatch_approved().await.unwrap();
    {
        let sent = r.lidarr.0.lock().unwrap();
        assert_eq!(sent.added_albums.len(), 10);
        assert!(sent.added_albums.iter().all(|a| a.quality_profile_id == 7));
    }
    // What is still on its way holds the next ones back.
    r.clock.fetch_add(DAY, SeqCst);
    assert_eq!(r.music.charts_run(&chart(30)).await.unwrap(), 0);
    // Taken back by hand: it is not asked for again, the rest of the twelve is.
    for q in &first {
        MusicRequestRepo::delete(&r.store, q.id).unwrap();
    }
    r.clock.fetch_add(DAY, SeqCst);
    assert_eq!(r.music.charts_run(&chart(30)).await.unwrap(), 2);
    r.clock.fetch_add(DAY, SeqCst);
    assert_eq!(r.music.charts_run(&chart(30)).await.unwrap(), 0);

    // Somebody's own request keeps the quality of the others.
    let own = crate::lidarr::request(
        &r,
        MusicRequestKind::Album,
        "cccccccc-0000-4000-8000-000000000001",
    );
    assert!(!asked_by_charts(&r.store, own));
    r.music.dispatch(own).await.unwrap();
    let sent = r.lidarr.0.lock().unwrap();
    assert_eq!(sent.added_albums.last().unwrap().quality_profile_id, 1);
}

#[tokio::test]
async fn what_is_there_and_what_only_an_album_has_is_left_alone() {
    let (r, admin) = ready();
    r.music.charts_save(&admin, wish(50)).unwrap();
    put_in_library(&r, "x", "y");
    let mut there = song(1, "Single");
    there.title = "Airbag".into();
    there.artists[0].name = "Radiohead".into();
    let mut unknown = song(2, "Single");
    unknown.on = None;
    let list = vec![there, unknown, song(3, "Album"), song(4, "EP")];
    assert_eq!(r.music.charts_run(&Chart(list)).await.unwrap(), 1);
    assert_eq!(rows(&r)[0].title, "Release 4");
}

#[tokio::test]
async fn a_full_disk_or_a_silent_source_asks_for_nothing_and_is_tried_again() {
    let (r, admin) = ready();
    r.music.charts_save(&admin, wish(10)).unwrap();
    for free in [Some(1_000_000_000), None] {
        r.lidarr.0.lock().unwrap().free = free;
        assert_eq!(r.music.charts_run(&chart(5)).await.unwrap(), 0);
        let v = r.music.charts_get(&admin).unwrap();
        assert_eq!(v.note.as_deref(), Some("Zu wenig freier Speicher."));
        r.clock.fetch_add(DAY / 24, SeqCst);
    }
    r.lidarr.0.lock().unwrap().free = Some(ROOMY);
    assert_eq!(r.music.charts_run(&Chart(vec![])).await.unwrap(), 0);
    assert!(rows(&r).is_empty());
    r.clock.fetch_add(DAY / 24, SeqCst);
    assert_eq!(r.music.charts_run(&chart(5)).await.unwrap(), 5);
    assert_eq!(r.music.charts_get(&admin).unwrap().note, None);
    // Off again: what came stays, nothing new comes.
    let off = ChartsInput {
        range: None,
        ..wish(10)
    };
    r.music.charts_save(&admin, off).unwrap();
    r.clock.fetch_add(2 * DAY, SeqCst);
    assert_eq!(r.music.charts_run(&chart(9)).await.unwrap(), 0);
    assert_eq!(rows(&r).len(), 5);
}
