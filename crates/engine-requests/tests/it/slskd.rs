//! Music requests fetched through the admin's own slskd: the client against recorded-shape answers
//! (hand-built from slskd's DTOs, no network), the matcher against golden result sets, and the
//! whole flow (search, grab, poll, import, available, wanted list) against a mock slskd and a
//! real database with real folders.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::music_requests::{
    AlbumFut, AlbumHeld, AlbumTracks, MusicAlbumHit, MusicAlbumInfo, MusicAvailabilityRepo,
    MusicRequestKind, MusicRequestPerm, MusicRights, MusicSearchResult,
};
use engine_domain::requests::RequestState;
use engine_domain::{Id, LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
use engine_requests::arr::{ArrError, Fut};
use engine_requests::crypto::Seal;
use engine_requests::lidarr::LidarrProgress;
use engine_requests::matcher::{
    Quality, Rules, Target, TrackTarget, rank, rank_track, search_text, why_not, why_not_track,
};
use engine_requests::slskd::{
    Enqueued, PeerResponse, SearchFile, SlskdApi, SlskdClient, SlskdConnector, SlskdStatus,
    Transfer, TransferStatus, parse_downloads, parse_responses,
};
use engine_requests::{
    Actor, HttpLidarrConnector, ImportTrigger, MusicRequests, MusicRequestsConfig, NewMusicRequest,
    SlskdInput, SlskdProbeInput, UsenetInput,
};
use serde_json::Value;
use swiftly_net::{HttpResponse, Method, MockTransport, Url};

use super::lidarr::{MockLidarr, input as lidarr_input};
use super::usenet::{FakeProwlarr, FakeSab, release};
use super::usenet_faults::Net;

const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const SONG: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
const SONG2: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d70";
const ARTIST: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";
const BENDS: &str = "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0001";
const KID_A: &str = "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0002";
const PABLO: &str = "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0003";
const NOW: i64 = 1_764_633_600_000;
const KEY: &str = "slskd-key-1234567890";
const MIN: i64 = 60_000;

fn fixture(name: &str) -> String {
    let p = format!("{}/tests/fixtures/slskd/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

fn responses(name: &str) -> Vec<PeerResponse> {
    parse_responses(&serde_json::from_str::<Value>(&fixture(name)).unwrap()).unwrap()
}

// ---- the client ----

fn base() -> Url {
    Url::parse("http://192.168.1.5:5030/slskd").unwrap()
}

#[tokio::test]
async fn client_reads_status_and_sends_the_key() {
    let t = MockTransport::new()
        .route("/server", 200, &fixture("server_state.json"))
        .route("/application/version", 200, "\"0.22.2.0\"");
    let c = SlskdClient::new(t, base(), KEY);
    let st = c.status().await.unwrap();
    assert_eq!(
        st,
        SlskdStatus {
            version: "0.22.2.0".into(),
            connected: true,
            logged_in: true,
            username: Some("swiftly".into())
        }
    );
    let r = c.transport().requests();
    assert!(
        r[0].url.path().starts_with("/slskd/api/v0/"),
        "{}",
        r[0].url
    );
    assert_eq!(r[0].header("x-api-key"), Some(KEY));
    // Something that is not slskd (a page, a list) is not accepted.
    let other = MockTransport::new().route("/server", 200, "[]");
    assert_eq!(
        SlskdClient::new(other, base(), KEY).status().await,
        Err(ArrError::NotFound)
    );
}

#[tokio::test]
async fn client_searches_reads_the_responses_and_deletes_the_search() {
    let done = fixture("search_state_done.json");
    let t = MockTransport::new()
        .route_method(Method::Post, "/searches", 200, &done)
        .route("/responses", 200, &fixture("search_flac_short_mp3_ok.json"))
        .fallback(HttpResponse::new(200, done.as_str()));
    let c = SlskdClient::new(t, base(), KEY);
    let got = c.search("radiohead ok computer").await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].username, "bob");
    assert_eq!(got[0].files.len(), 11);
    assert_eq!(got[0].files[0].length, Some(284));
    let reqs = c.transport().requests();
    let post: Value = serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(post["searchText"], "radiohead ok computer");
    assert_eq!(post["searchTimeout"], 12_000);
    let id = post["id"].as_str().unwrap();
    assert_eq!(id.len(), 36, "the client picks the search id: {id}");
    assert!(
        reqs.iter()
            .any(|r| r.url.path().ends_with(&format!("/searches/{id}/responses")))
    );
    let last = reqs.last().unwrap();
    assert_eq!(last.method, Method::Delete, "the search is cleaned up");
    assert!(last.url.path().ends_with(id));
}

#[tokio::test(start_paused = true)]
async fn client_reads_the_folders_found_even_when_slskd_never_marks_the_search_complete() {
    // A search that stays "in progress" past our wait still has its answers: they are used, not
    // thrown away (a thrown-away search cost the wish a long backoff).
    let open = r#"{"isComplete":false,"state":"InProgress"}"#;
    let t = MockTransport::new()
        .route_method(Method::Post, "/searches", 200, open)
        .route("/responses", 200, &fixture("search_flac_short_mp3_ok.json"))
        .fallback(HttpResponse::new(200, open));
    let c = SlskdClient::new(t, base(), KEY);
    let got = c.search("radiohead ok computer").await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(
        c.transport().requests().last().unwrap().method,
        Method::Delete,
        "the search is cleaned up"
    );
}

#[tokio::test]
async fn client_passes_a_429_on_and_still_cleans_up() {
    let t = MockTransport::new().route_method(
        Method::Post,
        "/searches",
        429,
        "Only one concurrent operation is permitted. Wait until the previous request completes",
    );
    let c = SlskdClient::new(t, base(), KEY);
    assert!(matches!(c.search("x y").await, Err(ArrError::Http(429, _))));
    assert_eq!(
        c.transport().requests().last().unwrap().method,
        Method::Delete
    );
}

#[tokio::test]
async fn client_enqueues_lists_and_cancels() {
    let t = MockTransport::new()
        .route_method(
            Method::Post,
            "/transfers/downloads/ann%20e",
            201,
            &fixture("enqueue_ok.json"),
        )
        .route_method(
            Method::Get,
            "/transfers/downloads/alice",
            200,
            &fixture("downloads_alice.json"),
        )
        .route_method(Method::Get, "/transfers/downloads/nobody", 404, "")
        .route_method(Method::Delete, "/transfers/downloads/alice/abc", 204, "");
    let c = SlskdClient::new(t, base(), KEY);
    let e = c
        .enqueue(
            "ann e",
            &[("a\\b\\01.flac".into(), 10), ("a\\b\\02.flac".into(), 20)],
        )
        .await
        .unwrap();
    assert_eq!((e.enqueued.len(), e.failed), (12, 0));
    let body: Value =
        serde_json::from_slice(c.transport().requests()[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body[0]["filename"], "a\\b\\01.flac");
    assert_eq!(body[1]["size"], 20);
    let l = c.downloads("alice").await.unwrap();
    assert_eq!(l.len(), 6);
    let st: Vec<_> = l.iter().map(|t| t.status.clone()).collect();
    assert_eq!(st[0], TransferStatus::Succeeded);
    assert_eq!(st[4], TransferStatus::InProgress);
    assert_eq!(st[5], TransferStatus::Waiting);
    assert!(c.downloads("nobody").await.unwrap().is_empty());
    c.cancel("alice", "abc").await.unwrap();
    let q = c.transport().last_request().unwrap();
    assert_eq!(q.url.query(), Some("remove=true"));
}

#[test]
fn transfer_states_are_read_from_the_flag_text() {
    use engine_requests::slskd::parse_status as p;
    assert_eq!(p("Completed, Succeeded"), TransferStatus::Succeeded);
    assert_eq!(
        p("Completed, TimedOut"),
        TransferStatus::Failed("TimedOut".into())
    );
    assert_eq!(
        p("Completed, Rejected"),
        TransferStatus::Failed("Rejected".into())
    );
    assert_eq!(
        p("Completed, Cancelled"),
        TransferStatus::Failed("Cancelled".into())
    );
    assert_eq!(p("Queued, Remotely"), TransferStatus::Waiting);
    assert_eq!(p("Initializing"), TransferStatus::Waiting);
    assert_eq!(p("InProgress"), TransferStatus::InProgress);
    assert_eq!(parse_downloads(&Value::Null), vec![]);
}

// ---- the matcher, golden result sets ----

fn target() -> Target {
    Target {
        title: "OK Computer".into(),
        artist: Some("Radiohead".into()),
        track_count: 12,
        total_ms: 3_203_000,
    }
}

fn best(name: &str) -> Option<(String, Quality, usize)> {
    let o = rank(&responses(name), &target(), &Rules::default(), &|_| false);
    o.picks
        .first()
        .map(|p| (p.username.clone(), p.quality, p.files.len()))
}

#[test]
fn golden_one_complete_flac_folder() {
    assert_eq!(
        best("search_flac_complete.json"),
        Some(("alice".into(), Quality::Flac, 12))
    );
}

#[test]
fn golden_a_folder_one_track_short_loses_to_a_complete_mp3() {
    assert_eq!(
        best("search_flac_short_mp3_ok.json"),
        Some(("carol".into(), Quality::Mp3, 12))
    );
}

#[test]
fn golden_flac_beats_mp3_even_from_a_slower_busier_peer() {
    let o = rank(
        &responses("search_flac_and_mp3_prefer_flac.json"),
        &target(),
        &Rules::default(),
        &|_| false,
    );
    assert_eq!(o.picks.len(), 2);
    assert_eq!(o.picks[0].username, "erin");
    assert_eq!(o.picks[1].username, "dave");
    // With FLAC switched off only the MP3 remains.
    let r = Rules {
        formats: vec!["mp3".into()],
        min_speed: 0,
    };
    let o = rank(
        &responses("search_flac_and_mp3_prefer_flac.json"),
        &target(),
        &r,
        &|_| false,
    );
    assert_eq!(o.picks.len(), 1);
    assert_eq!(o.picks[0].username, "dave");
}

#[test]
fn golden_another_album_with_the_same_track_count_is_not_taken() {
    let o = rank(
        &responses("search_wrong_album_same_count.json"),
        &target(),
        &Rules::default(),
        &|_| false,
    );
    assert!(o.picks.is_empty());
    assert_eq!((o.rejected.wrong_name, o.rejected.wrong_length), (1, 1));
    assert_eq!(why_not(&o).0, "no_match");
}

#[test]
fn golden_locked_files_make_a_folder_unusable() {
    assert_eq!(
        best("search_locked_files.json"),
        Some(("ivy".into(), Quality::Flac, 12))
    );
}

#[test]
fn golden_low_bitrate_mp3_is_not_taken() {
    let o = rank(
        &responses("search_only_low_bitrate.json"),
        &target(),
        &Rules::default(),
        &|_| false,
    );
    assert!(o.picks.is_empty());
    assert_eq!(o.rejected.wrong_format, 2);
}

#[test]
fn golden_two_disc_folders_are_one_album() {
    let o = rank(
        &responses("search_two_discs_one_album.json"),
        &target(),
        &Rules::default(),
        &|_| false,
    );
    assert_eq!(o.picks.len(), 1);
    let p = &o.picks[0];
    assert_eq!(p.files.len(), 12);
    assert!(p.files[0].0.contains("CD1") && p.files[11].0.contains("CD2"));
}

#[test]
fn golden_a_deluxe_edition_with_more_tracks_is_not_the_album() {
    assert_eq!(best("search_deluxe_has_extra_tracks.json"), None);
}

#[test]
fn golden_nothing_found_and_missing_length_tags() {
    let none = rank(
        &responses("search_no_responses.json"),
        &target(),
        &Rules::default(),
        &|_| false,
    );
    assert_eq!(why_not(&none).0, "no_results");
    // No length reported: the count and name still decide, the length check is skipped.
    assert_eq!(
        best("search_no_length_tags.json"),
        Some(("noel".into(), Quality::Flac, 12))
    );
}

#[test]
fn length_tolerance_is_five_percent_and_banned_or_slow_peers_are_skipped() {
    let mut t = target();
    t.total_ms = (3_203_000_f64 * 1.049) as u64;
    assert!(
        !rank(
            &responses("search_flac_complete.json"),
            &t,
            &Rules::default(),
            &|_| false
        )
        .picks
        .is_empty()
    );
    t.total_ms = (3_203_000_f64 * 1.07) as u64;
    assert!(
        rank(
            &responses("search_flac_complete.json"),
            &t,
            &Rules::default(),
            &|_| false
        )
        .picks
        .is_empty()
    );
    let o = rank(
        &responses("search_flac_complete.json"),
        &target(),
        &Rules::default(),
        &|u| u == "alice",
    );
    assert!(o.picks.is_empty() && o.rejected.banned == 1);
    let slow = Rules {
        formats: vec!["flac".into()],
        min_speed: 10_000_000,
    };
    let o = rank(
        &responses("search_flac_complete.json"),
        &target(),
        &slow,
        &|_| false,
    );
    assert!(o.picks.is_empty() && o.rejected.slow == 1);
    assert_eq!(
        search_text(Some("Radiohead"), "OK Computer"),
        "radiohead ok computer"
    );
}

// ---- the whole flow ----

#[derive(Default)]
struct Calls {
    searches: Vec<String>,
    answers: VecDeque<Result<Vec<PeerResponse>, ArrError>>,
    enqueues: Vec<(String, usize)>,
    /// What slskd lists as downloads.
    transfers: Vec<Transfer>,
    cancels: Vec<String>,
    /// Like the real slskd: the first cancel only ends a running transfer (it stays listed as
    /// cancelled), the next one removes it.
    lingers: bool,
    /// How the next orders go; the usual way when empty.
    orders: VecDeque<Order>,
    /// slskd does not answer lists and cancels.
    away: bool,
    /// slskd answers every cancel with an error and goes on loading.
    stubborn: bool,
    /// The next cancel never gets its answer.
    hang_cancel: bool,
    /// A search takes a moment, so a second round can start while it runs.
    slow_search: bool,
    /// A search ends only when this is told.
    hold: Option<Arc<tokio::sync::Notify>>,
}

/// What happens to an order.
enum Order {
    /// slskd takes it, the answer never reaches the engine.
    AnswerLost,
    /// It never reaches slskd.
    NeverArrived,
    /// slskd takes it, the engine is still waiting for the answer.
    Hangs,
    /// slskd takes it and answers a moment later.
    Slow,
    /// slskd answers with this error and takes nothing.
    Refused(u16, &'static str),
    /// slskd takes only the first files.
    Part(usize),
}

#[derive(Clone, Default)]
struct MockSlskd(Arc<Mutex<Calls>>);

impl SlskdConnector for MockSlskd {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn SlskdApi>, ArrError> {
        Ok(Box::new(self.clone()))
    }
}

impl SlskdApi for MockSlskd {
    fn status(&self) -> Fut<'_, SlskdStatus> {
        Box::pin(async {
            Ok(SlskdStatus {
                version: "0.22".into(),
                connected: true,
                logged_in: true,
                username: Some("swiftly".into()),
            })
        })
    }
    fn search(&self, text: &str) -> Fut<'_, Vec<PeerResponse>> {
        let mut c = self.0.lock().unwrap();
        c.searches.push(text.into());
        let r = c.answers.pop_front().unwrap_or(Ok(Vec::new()));
        let slow = c.slow_search;
        let hold = c.hold.clone();
        Box::pin(async move {
            if let Some(h) = hold {
                h.notified().await;
            }
            if slow {
                tokio::task::yield_now().await;
            }
            r
        })
    }
    fn enqueue(&self, user: &str, files: &[(String, u64)]) -> Fut<'_, Enqueued> {
        let mut c = self.0.lock().unwrap();
        c.enqueues.push((user.into(), files.len()));
        let n = c.enqueues.len();
        let order = c.orders.pop_front();
        match order {
            Some(Order::NeverArrived) => {
                return Box::pin(async { Err(ArrError::Network("connection refused".into())) });
            }
            Some(Order::Refused(code, text)) => {
                return Box::pin(async move { Err(ArrError::Http(code, text.into())) });
            }
            _ => {}
        }
        let most = match order {
            Some(Order::Part(n)) => n,
            _ => files.len(),
        };
        // Like the real slskd: a file that is already on its way from this user is refused.
        let made: Vec<Transfer> = files
            .iter()
            .enumerate()
            .filter(|(_, (f, _))| {
                !c.transfers.iter().any(|t| {
                    t.username == user
                        && t.filename == *f
                        && matches!(
                            t.status,
                            TransferStatus::Waiting | TransferStatus::InProgress
                        )
                })
            })
            .take(most)
            .map(|(i, (f, s))| Transfer {
                id: format!("t{n}-{i}"),
                username: user.into(),
                filename: f.clone(),
                size: *s,
                bytes: 0,
                status: TransferStatus::Waiting,
            })
            .collect();
        c.transfers.extend(made.clone());
        let failed = files.len() - made.len();
        Box::pin(async move {
            match order {
                Some(Order::AnswerLost) => return Err(ArrError::Network("timed out".into())),
                Some(Order::Hangs) => std::future::pending().await,
                Some(Order::Slow) => tokio::time::sleep(std::time::Duration::from_secs(5)).await,
                _ => {}
            }
            Ok(Enqueued {
                enqueued: made,
                failed,
            })
        })
    }
    fn downloads(&self, user: &str) -> Fut<'_, Vec<Transfer>> {
        let c = self.0.lock().unwrap();
        if c.away {
            return Box::pin(async { Err(ArrError::Network("connection refused".into())) });
        }
        let l: Vec<Transfer> = c
            .transfers
            .iter()
            .filter(|t| t.username == user)
            .cloned()
            .collect();
        Box::pin(async move { Ok(l) })
    }
    fn cancel(&self, _: &str, id: &str) -> Fut<'_, ()> {
        let mut c = self.0.lock().unwrap();
        if c.away {
            return Box::pin(async { Err(ArrError::Network("connection refused".into())) });
        }
        if c.stubborn {
            return Box::pin(async { Err(ArrError::Http(500, String::new())) });
        }
        c.cancels.push(id.into());
        if std::mem::take(&mut c.hang_cancel) {
            c.transfers.retain(|t| t.id != id);
            return Box::pin(std::future::pending());
        }
        let lingers = c.lingers;
        if let Some(t) = c.transfers.iter_mut().find(|t| t.id == id)
            && lingers
            && !matches!(t.status, TransferStatus::Failed(_))
        {
            t.status = TransferStatus::Failed("Cancelled".into());
            return Box::pin(async { Ok(()) });
        }
        c.transfers.retain(|t| t.id != id);
        Box::pin(async { Ok(()) })
    }
}

impl MockSlskd {
    fn answer(&self, fixture_name: &str) {
        self.0
            .lock()
            .unwrap()
            .answers
            .push_back(Ok(responses(fixture_name)));
    }
    fn answer_err(&self, e: ArrError) {
        self.0.lock().unwrap().answers.push_back(Err(e));
    }
    fn set_all(&self, s: TransferStatus) {
        for t in &mut self.0.lock().unwrap().transfers {
            t.status = s.clone();
            if s == TransferStatus::Succeeded {
                t.bytes = t.size;
            }
        }
    }
    /// Every listed download is running and has this many bytes.
    fn running(&self, bytes: u64) {
        self.set_all(TransferStatus::InProgress);
        for t in &mut self.0.lock().unwrap().transfers {
            t.bytes = bytes;
        }
    }
    fn searches(&self) -> usize {
        self.0.lock().unwrap().searches.len()
    }
}

struct Albums;
impl MusicAlbumInfo for Albums {
    fn artist_albums(
        &self,
        artist: &str,
    ) -> engine_domain::music_requests::CatalogAnswer<
        '_,
        Option<engine_domain::music_requests::MusicArtistDetail>,
    > {
        use engine_domain::music_requests::{MusicAlbumHit, MusicArtistDetail, MusicArtistHit};
        let known = artist == ARTIST;
        // The shape of a MusicBrainz release-group browse of Radiohead (types as it names them).
        let hit =
            |mbid: &str, title: &str, primary: &str, secondary: &[&str], year: i32| MusicAlbumHit {
                mbid: mbid.into(),
                title: title.into(),
                artist: Some("Radiohead".into()),
                artist_mbid: Some(ARTIST.into()),
                primary_type: Some(primary.into()),
                secondary_types: secondary.iter().map(|s| (*s).to_owned()).collect(),
                year: Some(year),
                release_date: None,
                cover_url: String::new(),
            };
        Box::pin(async move {
            Ok(known.then(|| MusicArtistDetail {
                artist: MusicArtistHit {
                    mbid: ARTIST.into(),
                    name: "Radiohead".into(),
                    disambiguation: None,
                    country: Some("GB".into()),
                },
                albums: vec![
                    hit(KID_A, "Kid A", "Album", &[], 2000),
                    hit(ALBUM, "OK Computer", "Album", &[], 1997),
                    hit(BENDS, "The Bends", "Album", &[], 1995),
                    hit(PABLO, "Pablo Honey", "Album", &[], 1993),
                    hit(
                        "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0004",
                        "My Iron Lung",
                        "EP",
                        &[],
                        1994,
                    ),
                    hit(
                        "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0005",
                        "Creep",
                        "Single",
                        &[],
                        1992,
                    ),
                    hit(
                        "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0006",
                        "I Might Be Wrong",
                        "Album",
                        &["Live"],
                        2001,
                    ),
                    hit(
                        "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0007",
                        "Kid A Mnesia",
                        "Album",
                        &["Compilation"],
                        2021,
                    ),
                    // The same release group twice (a paged answer can repeat one).
                    hit(BENDS, "The Bends", "Album", &[], 1995),
                ],
            }))
        })
    }
    fn track_facts(
        &self,
        recording: &str,
    ) -> engine_domain::music_requests::CatalogAnswer<
        '_,
        Option<engine_domain::music_requests::TrackFacts>,
    > {
        let known = recording == SONG || recording == SONG2;
        Box::pin(async move {
            Ok(known.then(|| engine_domain::music_requests::TrackFacts {
                title: "Karma Police".into(),
                artist: Some("Radiohead".into()),
                album: Some("OK Computer".into()),
                year: Some(1997),
                length_ms: 264_000,
            }))
        })
    }
    fn tracks(&self, _: &str) -> AlbumFut<'_> {
        Box::pin(async {
            Ok(Some(AlbumTracks {
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
                year: Some(1997),
                track_count: 12,
                total_ms: 3_203_000,
            }))
        })
    }
}

#[derive(Default)]
/// (what was scanned, the engine stops at the moment the next scan is asked for, the disk of the
/// library is away)
struct Ingest(Mutex<Vec<PathBuf>>, AtomicBool, AtomicBool);
impl ImportTrigger for Ingest {
    fn ready(&self, _: &std::path::Path) -> bool {
        !self.2.load(Ordering::SeqCst)
    }
    fn scan(&self, folder: PathBuf) {
        assert!(!self.1.swap(false, Ordering::SeqCst), "the power is gone");
        self.0.lock().unwrap().push(folder);
    }
}

/// (everything in the library, files of the album, release groups the library holds)
/// (the library holds everything, the files of every album, the albums it holds, how many tracks of
/// which album it holds, the import it is asked for is read)
struct Have(
    AtomicBool,
    Mutex<Vec<PathBuf>>,
    Mutex<Vec<String>>,
    Mutex<Vec<(&'static str, u32)>>,
    AtomicBool,
    Mutex<Vec<(MusicRequestKind, String, Vec<PathBuf>)>>,
);
impl MusicAvailabilityRepo for Have {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_files(&self, _: &str) -> engine_domain::Result<Vec<PathBuf>> {
        Ok(self.1.lock().unwrap().clone())
    }
    fn album_in_library(&self, mbid: &str) -> engine_domain::Result<bool> {
        Ok(self.0.load(Ordering::SeqCst) || self.2.lock().unwrap().iter().any(|m| m == mbid))
    }
    fn artist_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn track_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(self.0.load(Ordering::SeqCst))
    }
    fn album_held(&self, mbid: &str) -> engine_domain::Result<AlbumHeld> {
        let some = self.3.lock().unwrap().iter().find(|x| x.0 == mbid).copied();
        let tracks = match some {
            Some((_, n)) => n,
            None if self.album_in_library(mbid)? => u32::MAX,
            None => 0,
        };
        Ok(AlbumHeld {
            tracks,
            at_least: 0,
        })
    }
    fn link_imported(
        &self,
        files: &[PathBuf],
        kind: MusicRequestKind,
        mbid: &str,
        _: i64,
    ) -> engine_domain::Result<bool> {
        let call = (kind, mbid.to_owned(), files.to_vec());
        self.5.lock().unwrap().push(call);
        Ok(self.4.load(Ordering::SeqCst))
    }
}

struct Rig {
    store: Store,
    music: MusicRequests,
    slskd: MockSlskd,
    ingest: Arc<Ingest>,
    have: Arc<Have>,
    clock: Arc<AtomicI64>,
    admin: Actor,
    root: PathBuf,
    downloads: PathBuf,
    work: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

fn unique_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "swiftly-slskd-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The music requests of an engine that starts on this store.
fn engine(
    store: &Store,
    clock: &Arc<AtomicI64>,
    slskd: &MockSlskd,
    have: &Arc<Have>,
    ingest: &Arc<Ingest>,
) -> MusicRequests {
    MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new({
            let c = Arc::clone(clock);
            move || c.load(Ordering::SeqCst)
        }),
    })
    .with_slskd(
        Arc::new(slskd.clone()),
        Seal::new(b"test-master-key"),
        Arc::clone(have) as Arc<dyn MusicAvailabilityRepo>,
        Arc::new(Albums),
        Arc::clone(ingest) as Arc<dyn ImportTrigger>,
    )
}

/// The engine was killed and starts again: only the database is left.
fn restart(r: &mut Rig) {
    r.music = engine(&r.store, &r.clock, &r.slskd, &r.have, &r.ingest);
}

fn rig() -> Rig {
    let work = unique_dir();
    let root = work.join("music");
    let downloads = work.join("downloads");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let store = Store::new();
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let clock = Arc::new(AtomicI64::new(NOW));
    let slskd = MockSlskd::default();
    let ingest = Arc::new(Ingest::default());
    let have = Arc::new(Have(
        AtomicBool::new(false),
        Mutex::new(Vec::new()),
        Mutex::new(Vec::new()),
        Mutex::new(Vec::new()),
        AtomicBool::new(false),
        Mutex::new(Vec::new()),
    ));
    let music = engine(&store, &clock, &slskd, &have, &ingest);
    Rig {
        store,
        music,
        slskd,
        ingest,
        have,
        clock,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
        root,
        downloads,
        work,
    }
}

fn input(r: &Rig) -> SlskdInput {
    SlskdInput {
        url: "http://192.168.1.5:5030".into(),
        api_key: Some(KEY.into()),
        downloads_dir: r.downloads.to_string_lossy().into_owned(),
        mode: None,
        formats: None,
        min_speed_kib: None,
        enabled: None,
    }
}

fn connect(r: &Rig) {
    r.music.slskd_save(&r.admin, input(r)).unwrap();
}

fn request(r: &Rig) -> Id {
    let q = r
        .music
        .create(
            &r.admin,
            NewMusicRequest {
                kind: MusicRequestKind::Album,
                mbid: ALBUM.into(),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
            },
        )
        .unwrap();
    assert_eq!(q.state, RequestState::Approved);
    q.id
}

fn state(r: &Rig, id: Id) -> RequestState {
    r.music.get(&r.admin, id).unwrap().state
}

fn note(r: &Rig, id: Id) -> String {
    r.music.get(&r.admin, id).unwrap().error.unwrap_or_default()
}

fn advance(r: &Rig, ms: i64) {
    r.clock.fetch_add(ms, Ordering::SeqCst);
}

/// The usual rounds, one every half a minute.
async fn watch(r: &Rig, minutes: i64) {
    for _ in 0..minutes * 2 {
        advance(r, MIN / 2);
        r.music.slskd_run().await.unwrap();
    }
}

/// Puts the granted files where slskd would have written them.
fn write_downloads(r: &Rig, folder: &str) {
    let dir = r.downloads.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let list = r.slskd.0.lock().unwrap().transfers.clone();
    for t in list {
        let name = t.filename.rsplit('\\').next().unwrap().to_owned();
        let f = std::fs::File::create(dir.join(name)).unwrap();
        f.set_len(t.size).unwrap();
    }
    std::fs::write(dir.join("cover.jpg"), b"jpg").unwrap();
}

fn artist_request(r: &Rig, mbid: &str) -> Id {
    let q = r
        .music
        .create(
            &r.admin,
            NewMusicRequest {
                kind: MusicRequestKind::Artist,
                mbid: mbid.into(),
                title: "Radiohead".into(),
                artist: None,
            },
        )
        .unwrap();
    assert_eq!(q.state, RequestState::Approved);
    q.id
}

fn album_titles(r: &Rig) -> Vec<String> {
    let mut t: Vec<String> = r
        .music
        .list(&r.admin, Default::default())
        .unwrap()
        .into_iter()
        .filter(|q| q.kind == MusicRequestKind::Album)
        .map(|q| q.title)
        .collect();
    t.sort();
    t
}

#[tokio::test]
async fn an_artist_becomes_one_album_request_per_studio_album_and_each_takes_the_slskd_path() {
    let r = rig();
    connect(&r);
    // OK Computer was requested earlier; Kid A is in the library already.
    let earlier = request(&r);
    r.have.2.lock().unwrap().push(KID_A.into());
    let id = artist_request(&r, ARTIST);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.adopted, 2, "the artist, and the earlier album request");
    assert_eq!(state(&r, id), RequestState::Processing);
    assert!(note(&r, id).contains("0 of 3 albums"), "{}", note(&r, id));
    // No EP, single, live album or compilation; no second Pablo Honey; no Kid A.
    assert_eq!(
        album_titles(&r),
        vec!["OK Computer", "Pablo Honey", "The Bends"]
    );
    assert_eq!(run.grabbed, 1, "the earlier request is on its way already");
    let kids = r.music.list(&r.admin, Default::default()).unwrap();
    let kid = kids.iter().find(|q| q.title == "The Bends").unwrap();
    assert_eq!(kid.artist.as_deref(), Some("Radiohead"));
    assert_eq!(
        kid.state,
        RequestState::Approved,
        "taken by slskd in the next round"
    );
    // The next rounds work the albums one search at a time, the usual way.
    // (the one answer on file is OK Computer's folder: the other albums find nothing fitting)
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.adopted, run.searched), (2, 1));
    assert!(r.slskd.0.lock().unwrap().searches[1].starts_with("radiohead "));
    // More rounds neither ask MusicBrainz again nor make more requests.
    r.music.slskd_run().await.unwrap();
    assert_eq!(album_titles(&r).len(), 3);
    assert_eq!(state(&r, earlier), RequestState::Processing);
    // The library gets everything: the albums end, and with them the artist.
    r.have.0.store(true, Ordering::SeqCst);
    r.music.slskd_run().await.unwrap();
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
    assert_eq!(state(&r, earlier), RequestState::Available);
}

#[tokio::test]
async fn an_artist_whose_albums_are_all_in_the_library_is_available_at_once() {
    let r = rig();
    connect(&r);
    r.have.0.store(true, Ordering::SeqCst);
    let id = artist_request(&r, ARTIST);
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
    assert!(album_titles(&r).is_empty());
    assert_eq!(r.slskd.searches(), 0);
}

#[tokio::test]
async fn an_unknown_artist_fails_with_a_reason_and_an_artist_with_failed_albums_is_partly_available()
 {
    let r = rig();
    connect(&r);
    let id = artist_request(&r, "11111111-2222-4333-8444-555555555555");
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    assert!(note(&r, id).contains("does not know this artist"));
    // Two of the albums end available, the rest fail: the artist is partly available.
    let id = artist_request(&r, ARTIST);
    r.music.slskd_run().await.unwrap();
    let kids = r.music.list(&r.admin, Default::default()).unwrap();
    for q in kids.iter().filter(|q| q.kind == MusicRequestKind::Album) {
        if q.title == "OK Computer" {
            r.have.2.lock().unwrap().push(q.mbid.clone());
        } else {
            r.music.wanted_cancel(&r.admin, q.id).await.ok();
            r.music.decline(&r.admin, q.id, None).unwrap();
        }
    }
    r.music.slskd_run().await.unwrap();
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::PartiallyAvailable);
}

#[tokio::test]
async fn an_album_goes_from_approved_to_available_through_slskd() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.adopted, run.searched, run.grabbed), (1, 1, 1));
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(
        r.slskd.0.lock().unwrap().searches,
        vec!["radiohead ok computer"]
    );
    assert_eq!(
        r.slskd.0.lock().unwrap().enqueues,
        vec![("alice".to_owned(), 12)]
    );
    assert!(note(&r, id).contains("Downloading 12 files (flac) from alice"));
    // Still queued: nothing moves.
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.imported, 0);
    assert!(note(&r, id).contains("0 of 12"));
    // slskd finished and wrote the files.
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.imported, 1);
    let dest = r
        .root
        .join("Swiftly Import")
        .join("Radiohead - OK Computer (1997)");
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        13,
        "12 tracks and the cover"
    );
    assert!(dest.join("cover.jpg").exists());
    assert!(
        !r.downloads.join("1997 - OK Computer").exists(),
        "the empty source folder is gone"
    );
    assert_eq!(*r.ingest.0.lock().unwrap(), vec![dest]);
    assert_eq!(
        r.slskd.0.lock().unwrap().cancels.len(),
        12,
        "slskd's list is cleaned"
    );
    assert_eq!(state(&r, id), RequestState::Processing);
    // The library now has the album by its MusicBrainz id.
    r.have.0.store(true, Ordering::SeqCst);
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
}

#[tokio::test]
async fn nothing_found_waits_with_a_growing_pause_and_the_admin_can_retry() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_no_responses.json");
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!(w.len(), 1);
    assert_eq!(
        (w[0].stage, w[0].attempts, w[0].reason.as_str()),
        ("wanted", 1, "no_results")
    );
    assert_eq!(w[0].next_attempt_at, Some(NOW + 30 * MIN));
    assert_eq!(w[0].title, "OK Computer");
    assert!(note(&r, id).contains("try 1"));
    // Not due yet: no second search.
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.searches(), 1);
    advance(&r, 31 * MIN);
    r.slskd.answer("search_only_low_bitrate.json");
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!((w[0].attempts, w[0].reason.as_str()), (2, "no_match"));
    assert_eq!(w[0].next_attempt_at, Some(NOW + 31 * MIN + 60 * MIN));
    assert!(w[0].note.contains("not allowed"), "{}", w[0].note);
    // The admin wants it now.
    r.music.wanted_retry(&r.admin, id).unwrap();
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.grabbed, 1);
    assert_eq!(
        r.music.wanted_list(&r.admin).unwrap()[0].stage,
        "downloading"
    );
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn a_429_from_slskd_waits_a_minute_and_costs_no_try() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd
        .answer_err(ArrError::Http(429, "Only one concurrent operation".into()));
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!((w[0].attempts, w[0].reason.as_str()), (0, "slskd_busy"));
    assert_eq!(w[0].next_attempt_at, Some(NOW + MIN));
    r.music.slskd_run().await.unwrap();
    assert_eq!(
        r.slskd.searches(),
        1,
        "not asked again before the minute is over"
    );
    advance(&r, MIN + 1);
    r.slskd.answer("search_flac_complete.json");
    assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
}

fn request_mbid(r: &Rig, mbid: &str) -> Id {
    r.music
        .create(
            &r.admin,
            NewMusicRequest {
                kind: MusicRequestKind::Album,
                mbid: mbid.into(),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
            },
        )
        .unwrap()
        .id
}

#[tokio::test]
async fn a_new_wish_asks_for_a_round_at_once_and_a_searched_one_does_not() {
    let r = rig();
    connect(&r);
    assert!(!r.music.wants_round());
    request(&r);
    assert!(r.music.wants_round(), "approved: search it now");
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    assert!(!r.music.wants_round(), "downloading: nothing is due");
}

#[tokio::test]
async fn a_failed_first_search_is_tried_again_within_seconds() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd
        .answer_err(ArrError::Network("slskd search did not finish".into()));
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.searches(), 1);
    // Not 30 s, not 15 minutes: a few seconds, and the search goes out again.
    advance(&r, 6_000);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 1));
}

#[tokio::test]
async fn a_wish_whose_search_fails_does_not_hold_back_the_next_wish() {
    let r = rig();
    connect(&r);
    request(&r);
    request_mbid(&r, BENDS);
    r.slskd
        .answer_err(ArrError::Network("slskd search did not finish".into()));
    r.music.slskd_run().await.unwrap();
    let failed: Vec<String> = r
        .music
        .wanted_list(&r.admin)
        .unwrap()
        .into_iter()
        .filter(|w| w.reason != "queued")
        .map(|w| w.request_id)
        .collect();
    assert_eq!(failed.len(), 1, "one job carries the failure");
    advance(&r, 6_000);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.grabbed, 1);
    let w = r.music.wanted_list(&r.admin).unwrap();
    let going = w.iter().find(|w| w.stage == "downloading").unwrap();
    assert_ne!(going.request_id, failed[0], "the other wish got the search");
}

#[tokio::test]
async fn a_failed_download_sends_the_user_away_and_the_next_search_takes_another() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_and_mp3_prefer_flac.json");
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.0.lock().unwrap().enqueues[0].0, "erin");
    r.slskd.set_all(TransferStatus::Failed("TimedOut".into()));
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str()),
        ("wanted", "download_failed")
    );
    assert!(w[0].note.contains("erin"));
    assert!(
        !r.slskd.0.lock().unwrap().cancels.is_empty(),
        "the dead transfers are removed"
    );
    advance(&r, 31 * MIN);
    r.slskd.answer("search_flac_and_mp3_prefer_flac.json");
    r.music.slskd_run().await.unwrap();
    assert_eq!(
        r.slskd.0.lock().unwrap().enqueues[1].0,
        "dave",
        "erin is skipped for hours"
    );
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn two_rounds_at_once_search_and_download_an_album_once() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.0.lock().unwrap().slow_search = true;
    // Two peers have the album: a second search would take it from the other one as well.
    r.slskd.answer("search_flac_and_mp3_prefer_flac.json");
    r.slskd.answer("search_flac_and_mp3_prefer_flac.json");
    let (a, b) = tokio::join!(r.music.slskd_run(), r.music.slskd_run_now(&r.admin));
    assert_eq!(a.unwrap().grabbed + b.unwrap().grabbed, 1);
    {
        let c = r.slskd.0.lock().unwrap();
        assert_eq!((c.searches.len(), c.enqueues.len()), (1, 1));
    }
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
    // The lock is free again after the round.
    request(&r);
    assert_eq!(r.music.slskd_run().await.unwrap().searched, 1);
}

#[tokio::test]
async fn a_download_that_never_moves_is_given_up() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    // The user has a long queue: that may take hours.
    watch(&r, 175).await;
    assert_eq!(stage(&r).0, "downloading");
    watch(&r, 10).await;
    assert_eq!(stage(&r), ("wanted", "stalled".into()));
}

#[tokio::test]
async fn a_user_who_stops_sending_is_left_and_the_next_one_is_asked() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    r.slskd.running(10);
    foreign(&r, TWO, "dave", TransferStatus::Succeeded);
    foreign(&r, TWO, "erin", TransferStatus::Waiting);
    watch(&r, 14).await;
    // One more byte in one file of the album is progress.
    r.slskd.0.lock().unwrap().transfers[3].bytes = 11;
    watch(&r, 14).await;
    assert_eq!(stage(&r).0, "downloading");
    watch(&r, 3).await;
    assert_eq!(stage(&r), ("wanted", "stalled".into()));
    {
        let c = r.slskd.0.lock().unwrap();
        assert!(c.cancels.iter().all(|t| t.starts_with("t1-")), "only ours");
        assert!(c.transfers.iter().all(|t| t.id.starts_with("hand-")));
        assert!(!c.transfers.is_empty());
    }
    advance(&r, 31 * MIN);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    assert_eq!(users(&r), ["erin", "dave"]);
}

#[tokio::test]
async fn the_time_in_a_users_queue_is_not_held_against_a_download_that_starts() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    watch(&r, 120).await;
    r.slskd.running(0);
    watch(&r, 14).await;
    assert_eq!(stage(&r).0, "downloading");
    watch(&r, 3).await;
    assert_eq!(stage(&r), ("wanted", "stalled".into()));
}

#[tokio::test]
async fn only_the_time_slskd_was_seen_standing_still_counts() {
    let mut r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    // Queued, and the engine is off for a night.
    advance(&r, 8 * 60 * MIN);
    restart(&mut r);
    watch(&r, 1).await;
    assert_eq!(stage(&r).0, "downloading");
    r.slskd.running(10);
    watch(&r, 10).await;
    advance(&r, 8 * 60 * MIN);
    restart(&mut r);
    r.music.slskd_run().await.unwrap();
    assert_eq!(stage(&r).0, "downloading", "not at once after a restart");
    r.slskd.0.lock().unwrap().away = true;
    watch(&r, 60).await;
    r.slskd.0.lock().unwrap().away = false;
    watch(&r, 2).await;
    assert_eq!(stage(&r).0, "downloading", "slskd was away, not the user");
    // What was seen before the restart still counts.
    watch(&r, 6).await;
    assert_eq!(stage(&r), ("wanted", "stalled".into()));
}

#[tokio::test]
async fn the_next_user_is_asked_only_once_slskd_has_stopped_the_last_download() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    r.slskd.running(10);
    r.slskd.0.lock().unwrap().stubborn = true;
    watch(&r, 16).await;
    assert_eq!(stage(&r), ("wanted", "stalled".into()));
    advance(&r, 31 * MIN);
    r.slskd.answer(TWO);
    watch(&r, 1).await;
    assert_eq!(users(&r), ["erin"], "the old download still runs");
    r.slskd.0.lock().unwrap().stubborn = false;
    watch(&r, 1).await;
    assert_eq!(users(&r), ["erin", "dave"]);
    let c = r.slskd.0.lock().unwrap();
    assert!(c.transfers.iter().all(|t| t.username == "dave"));
}

/// An order slskd still loads after it was given up, because it takes no cancel.
async fn still_loading(r: &Rig) -> Id {
    connect(r);
    let id = request(r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    r.slskd.running(10);
    r.slskd.0.lock().unwrap().stubborn = true;
    watch(r, 16).await;
    assert_eq!(stage(r), ("wanted", "stalled".into()));
    id
}

#[tokio::test]
async fn while_slskd_still_loads_the_album_nothing_new_is_ordered_however_long_it_takes() {
    let mut r = rig();
    let id = still_loading(&r).await;
    for _ in 0..3 {
        advance(&r, 25 * 60 * MIN);
        r.slskd.answer(TWO);
        r.music.slskd_run().await.unwrap();
        restart(&mut r);
    }
    assert_eq!(users(&r), ["erin"]);
    assert_eq!(stage(&r), ("wanted", "still_loading".into()));
    assert!(note(&r, id).contains("has not ended"), "{}", note(&r, id));
    // Ended is enough: that slskd does not clear its list loads nothing twice.
    r.slskd.set_all(TransferStatus::Failed("Errored".into()));
    watch(&r, 1).await;
    assert_eq!(users(&r).len(), 2);
}

#[tokio::test]
async fn an_album_asked_for_again_waits_for_the_end_of_its_old_download() {
    let r = rig();
    let id = still_loading(&r).await;
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    request(&r);
    r.slskd.answer(TWO);
    watch(&r, 2).await;
    assert_eq!(users(&r), ["erin"]);
    r.slskd.0.lock().unwrap().stubborn = false;
    watch(&r, 1).await;
    assert_eq!(users(&r), ["erin", "dave"]);
}

#[tokio::test]
async fn usenet_takes_over_only_once_slskd_has_ended_its_download_also_after_a_restart() {
    let mut r = rig();
    let (prowlarr, sab) = (FakeProwlarr::default(), FakeSab::default());
    let with_usenet = |r: &mut Rig| {
        restart(r);
        r.music = r.music.clone().with_usenet(
            Arc::new(prowlarr.clone()),
            Arc::new(sab.clone()),
            Seal::new(b"test-master-key"),
            Arc::clone(&r.have) as Arc<dyn MusicAvailabilityRepo>,
            Arc::new(Albums),
            Arc::clone(&r.ingest) as Arc<dyn ImportTrigger>,
        );
    };
    with_usenet(&mut r);
    let usenet = UsenetInput {
        prowlarr_url: "http://192.168.1.5:9696".into(),
        prowlarr_api_key: Some("prowlarr-key".into()),
        sab_url: "http://192.168.1.5:8080".into(),
        sab_api_key: Some("sab-key".into()),
        complete_dir: r.work.to_string_lossy().into_owned(),
        category: None,
        formats: None,
        after_tries: Some(1),
        enabled: None,
    };
    r.music.usenet_save(&r.admin, usenet).unwrap();
    let id = still_loading(&r).await;
    let found = release("a", "Radiohead - OK Computer FLAC", 300);
    let answers = [Ok(vec![found.clone()]), Ok(vec![found])];
    prowlarr.0.lock().unwrap().answers.extend(answers);
    let orders = || sab.0.lock().unwrap().added.len();
    let round = async |r: &Rig| {
        advance(r, 25 * 60 * MIN);
        r.music.backends_run().await.unwrap();
    };
    round(&r).await;
    with_usenet(&mut r);
    round(&r).await;
    assert_eq!(orders(), 0, "slskd still loads it");
    // Switched off, slskd goes on loading all the same.
    let off = SlskdInput {
        enabled: Some(false),
        ..input(&r)
    };
    r.music.slskd_save(&r.admin, off).unwrap();
    round(&r).await;
    // Neither does an admin's cancel and retry order it past slskd.
    r.music.wanted_cancel(&r.admin, id).await.unwrap();
    r.music.wanted_retry(&r.admin, id).unwrap();
    round(&r).await;
    round(&r).await;
    assert_eq!(orders(), 0, "nobody knows whether slskd still loads it");
    assert!(note(&r, id).contains("has not ended"), "{}", note(&r, id));

    r.slskd.0.lock().unwrap().stubborn = false;
    connect(&r);
    // A last try that finds nothing at slskd, then Usenet.
    round(&r).await;
    round(&r).await;
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
    assert_eq!(users(&r), ["erin"]);
    assert_eq!(orders(), 1);
}

#[tokio::test]
async fn files_missing_in_the_downloads_folder_fail_the_import_without_a_ban() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!(w[0].reason, "import_failed");
    assert!(w[0].note.contains("downloads folder"));
    assert!(r.ingest.0.lock().unwrap().is_empty());
    assert!(!r.root.join("Swiftly Import").exists());
}

#[tokio::test]
async fn cancel_fails_the_request_and_retry_takes_it_up_again() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.music.wanted_cancel(&r.admin, id).await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    assert_eq!(note(&r, id), "Cancelled by an admin");
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
    assert_eq!(
        r.slskd.0.lock().unwrap().cancels.len(),
        12,
        "its transfers are cancelled"
    );
    r.music.wanted_retry(&r.admin, id).unwrap();
    assert_eq!(state(&r, id), RequestState::Approved);
    r.slskd.answer("search_flac_complete.json");
    assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
    // A request that is deleted takes its job with it.
    r.music.delete(&r.admin, id).unwrap();
    r.music.slskd_run().await.unwrap();
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
}

/// Files of the grab as slskd leaves them while it works: one whole, one half written, next to
/// a file of someone else in the same folder and the same file name in another folder.
fn write_half_done(r: &Rig) {
    let dir = r.downloads.join("1997 - OK Computer");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::File::create(dir.join("01 - Airbag.flac"))
        .unwrap()
        .set_len(30_000_000)
        .unwrap();
    std::fs::write(dir.join("02 - Paranoid Android.flac"), b"half").unwrap();
    std::fs::write(dir.join("notes.txt"), b"mine").unwrap();
    let other = r.downloads.join("Other Album");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("01 - Airbag.flac"), b"other").unwrap();
}

#[tokio::test]
async fn deleting_a_request_while_it_downloads_cancels_the_transfers_and_removes_half_files_only() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::InProgress);
    write_half_done(&r);
    assert_eq!(r.slskd.0.lock().unwrap().transfers.len(), 12);
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    // No wait for the next round: slskd was told at once.
    {
        let c = r.slskd.0.lock().unwrap();
        assert_eq!(c.cancels.len(), 12, "every transfer is cancelled");
        assert!(c.transfers.is_empty());
    }
    assert!(r.music.get(&r.admin, id).is_err(), "the request is gone");
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
    let dir = r.downloads.join("1997 - OK Computer");
    assert!(
        dir.join("01 - Airbag.flac").exists(),
        "the whole file stays"
    );
    assert!(
        !dir.join("02 - Paranoid Android.flac").exists(),
        "the half file goes"
    );
    assert!(
        dir.join("notes.txt").exists(),
        "what is not the grab's stays"
    );
    assert!(r.downloads.join("Other Album/01 - Airbag.flac").exists());
    assert!(r.ingest.0.lock().unwrap().is_empty());
    assert!(!r.root.join("Swiftly Import").exists());
    // A later round has nothing left to cancel.
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.0.lock().unwrap().cancels.len(), 12);
}

#[tokio::test]
async fn deleting_a_request_removes_cancelled_transfers_that_slskd_still_lists() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::InProgress);
    r.slskd.0.lock().unwrap().lingers = true;
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let c = r.slskd.0.lock().unwrap();
    assert!(c.transfers.is_empty(), "nothing is left in slskd's list");
    assert_eq!(c.cancels.len(), 24, "cancelled, then removed");
    drop(c);
    assert!(r.music.get(&r.admin, id).is_err(), "the request is gone");
}

#[tokio::test]
async fn deleting_a_request_that_waits_or_was_never_sent_cancels_nothing_and_rights_stay() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(r.slskd.0.lock().unwrap().cancels.is_empty());
    // A person who may not even see the request neither stops nor deletes it.
    let user = Actor {
        id: Id::from_bytes([7; 16]),
        admin: false,
    };
    let id = request(&r);
    assert!(r.music.delete_and_stop(&user, id).await.is_err());
    assert!(r.slskd.0.lock().unwrap().cancels.is_empty());
    assert!(r.music.get(&r.admin, id).is_ok());
}

#[tokio::test]
async fn an_admin_cancel_also_removes_half_files_only() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    write_half_done(&r);
    r.music.wanted_cancel(&r.admin, id).await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    assert_eq!(r.slskd.0.lock().unwrap().cancels.len(), 12);
    let dir = r.downloads.join("1997 - OK Computer");
    assert!(dir.join("01 - Airbag.flac").exists());
    assert!(!dir.join("02 - Paranoid Android.flac").exists());
    assert!(dir.join("notes.txt").exists());
}

#[tokio::test]
async fn deleting_an_artist_request_stops_the_albums_on_their_way() {
    let r = rig();
    connect(&r);
    // OK Computer is on its way (requested alone first); the artist request adds the rest.
    request(&r);
    let id = artist_request(&r, ARTIST);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.grabbed, 1, "one album downloads");
    assert_eq!(
        album_titles(&r).len(),
        4,
        "Kid A, OK Computer, Pablo Honey, The Bends"
    );
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(album_titles(&r).is_empty(), "no album request is left");
    assert_eq!(r.slskd.0.lock().unwrap().cancels.len(), 12);
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.searches(), 1, "nothing is searched for it any more");
}

#[tokio::test]
async fn slskd_waits_for_lidarr_unless_it_is_the_main_backend() {
    let r = rig();
    // A connected Lidarr (saving needs no network).
    let music = r.music.clone().with_lidarr(
        Arc::new(HttpLidarrConnector),
        Seal::new(b"test-master-key"),
        Arc::clone(&r.have) as Arc<dyn MusicAvailabilityRepo>,
    );
    music
        .lidarr_save(
            &r.admin,
            serde_json::from_value(serde_json::json!({
                "url": "http://192.168.1.5:8686", "apiKey": "lidarr-key-1234567890",
                "qualityProfileId": 1, "metadataProfileId": 2, "rootFolder": "/music"
            }))
            .unwrap(),
        )
        .unwrap();
    connect(&r);
    let id = request(&r);
    let run = music.slskd_run().await.unwrap();
    assert_eq!(run.adopted, 0, "Lidarr has the album");
    assert_eq!(state(&r, id), RequestState::Approved);
    let mut i = input(&r);
    i.mode = Some("primary".into());
    music.slskd_save(&r.admin, i).unwrap();
    r.slskd.answer("search_flac_complete.json");
    assert_eq!(music.slskd_run().await.unwrap().adopted, 1);
    assert_eq!(state(&r, id), RequestState::Processing);
    // Lidarr's own sync never calls a request of slskd's "dropped by Lidarr".
    advance(&r, 3_600_000);
    assert_eq!(music.sync_open().await.unwrap(), 0);
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn the_connection_is_admin_only_sealed_and_checked() {
    let r = rig();
    let user = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    assert!(r.music.slskd_get(&user).is_err());
    assert!(r.music.wanted_list(&user).is_err());
    assert!(r.music.slskd_save(&user, input(&r)).is_err());
    // The first save needs a key; a folder the engine can not see is refused.
    let mut no_key = input(&r);
    no_key.api_key = None;
    assert!(r.music.slskd_save(&r.admin, no_key).is_err());
    let mut bad_dir = input(&r);
    bad_dir.downloads_dir = r.work.join("nope").to_string_lossy().into_owned();
    assert!(r.music.slskd_save(&r.admin, bad_dir).is_err());
    let mut rel = input(&r);
    rel.downloads_dir = "downloads".into();
    assert!(r.music.slskd_save(&r.admin, rel).is_err());
    let mut bad_mode = input(&r);
    bad_mode.mode = Some("both".into());
    assert!(r.music.slskd_save(&r.admin, bad_mode).is_err());
    let v = r.music.slskd_save(&r.admin, input(&r)).unwrap();
    assert_eq!(v.api_key, "****7890", "the key comes back masked");
    assert_eq!(
        (v.mode.as_str(), v.formats.len(), v.enabled),
        ("fallback", 2, true)
    );
    // Later saves keep the key for the same address, never for another.
    let mut again = input(&r);
    again.api_key = None;
    assert!(r.music.slskd_save(&r.admin, again).is_ok());
    let mut other = input(&r);
    other.api_key = None;
    other.url = "http://192.168.1.9:5030".into();
    assert!(r.music.slskd_save(&r.admin, other).is_err());
    let probe = r
        .music
        .slskd_probe(
            &r.admin,
            SlskdProbeInput {
                url: "http://192.168.1.5:5030".into(),
                api_key: None,
                downloads_dir: Some(r.downloads.to_string_lossy().into_owned()),
            },
        )
        .await
        .unwrap();
    assert!(probe.status.logged_in);
    assert_eq!(probe.downloads_dir_ok, Some(true));
    r.music.slskd_delete(&r.admin).unwrap();
    assert!(r.music.slskd_get(&r.admin).unwrap().is_none());
}

#[tokio::test]
async fn the_key_is_stored_sealed() {
    let r = rig();
    connect(&r);
    let raw = SettingRepo::get(&r.store, "music_requests.slskd")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(!raw.contains(KEY), "{raw}");
    assert!(raw.contains("downloadsDir"));
}

// ---- verify and quarantine ----

struct FakeProbe {
    ms: i64,
    container: &'static str,
}
impl engine_domain::HeaderProbe for FakeProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(
        &self,
        _: &std::path::Path,
        _: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        Ok(engine_domain::Tier1Info {
            container: self.container.into(),
            duration_ms: Some(self.ms),
            bitrate: None,
            streams: vec![],
            tags: None,
        })
    }
}

#[tokio::test]
async fn a_download_that_is_not_the_album_goes_to_quarantine_and_can_be_released_or_deleted() {
    let mut r = rig();
    // Twelve tracks of 100 s: the album is 3203 s long.
    r.music = r.music.clone().with_slskd_verify(Arc::new(FakeProbe {
        ms: 100_000,
        container: "flac",
    }));
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "Radiohead - OK Computer");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.imported, 0);
    assert!(r.ingest.0.lock().unwrap().is_empty(), "nothing was scanned");
    assert!(
        !r.root.join("Swiftly Import").exists(),
        "nothing entered the library"
    );
    let q = r.music.quarantine_list(&r.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!((q[0].reason.as_str(), q[0].files), ("wrong_length", 12));
    assert!(q[0].note.contains("add up to 1200 s"), "{}", q[0].note);
    assert_eq!(q[0].title, "OK Computer");
    assert!(
        r.downloads
            .join("Swiftly Quarantine")
            .join(&q[0].id)
            .is_dir()
    );
    assert!(note(&r, id).starts_with("Quarantined"), "{}", note(&r, id));
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str()),
        ("wanted", "quarantined")
    );
    // Only admins; and the id is a plain name.
    let user = Actor {
        id: Id::from_bytes([9; 16]),
        admin: false,
    };
    assert!(r.music.quarantine_list(&user).is_err());
    assert!(r.music.quarantine_delete(&r.admin, "../x").is_err());
    // Not into the bare mount point of a disk that is away.
    r.ingest.2.store(true, Ordering::SeqCst);
    let e = r.music.quarantine_release(&r.admin, &q[0].id).unwrap_err();
    assert!(
        matches!(e, engine_domain::EngineError::Offline { .. }),
        "{e:?}"
    );
    assert!(!r.root.join("Swiftly Import").exists());
    r.ingest.2.store(false, Ordering::SeqCst);
    // Release: into the import folder, scanned, the job waits for the library.
    r.music.quarantine_release(&r.admin, &q[0].id).unwrap();
    assert!(r.music.quarantine_list(&r.admin).unwrap().is_empty());
    assert_eq!(r.ingest.0.lock().unwrap().len(), 1);
    assert!(r.ingest.0.lock().unwrap()[0].starts_with(r.root.join("Swiftly Import")));
    assert_eq!(r.music.wanted_list(&r.admin).unwrap()[0].stage, "imported");
}

#[tokio::test]
async fn quarantine_delete_removes_the_files_and_a_good_download_passes_the_check() {
    let mut r = rig();
    r.music = r.music.clone().with_slskd_verify(Arc::new(FakeProbe {
        ms: 3_203_000 / 12,
        container: "mp3",
    }));
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "Radiohead - OK Computer");
    r.music.slskd_run().await.unwrap();
    // The files claim to be FLAC but are MP3: quarantined as a fake.
    let q = r.music.quarantine_list(&r.admin).unwrap();
    assert_eq!(q[0].reason, "fake_format");
    let dir = r.downloads.join("Swiftly Quarantine").join(&q[0].id);
    r.music.quarantine_delete(&r.admin, &q[0].id).unwrap();
    assert!(!dir.exists());
    assert!(r.music.quarantine_list(&r.admin).unwrap().is_empty());
    let _ = id;

    // A right album passes and is imported as before.
    let mut ok = rig();
    ok.music = ok.music.clone().with_slskd_verify(Arc::new(FakeProbe {
        ms: 3_203_000 / 12,
        container: "flac",
    }));
    connect(&ok);
    let id = request(&ok);
    ok.slskd.answer("search_flac_complete.json");
    ok.music.slskd_run().await.unwrap();
    ok.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&ok, "Radiohead - OK Computer");
    let run = ok.music.slskd_run().await.unwrap();
    assert_eq!(run.imported, 1);
    assert!(ok.music.quarantine_list(&ok.admin).unwrap().is_empty());
    let _ = id;
}

// ---- upgrade: FLAC replaces a lossy copy ----

/// The album sits in the library as three MP3 files; returns their paths.
fn lossy_in_library(r: &Rig) -> Vec<PathBuf> {
    let dir = r.root.join("Radiohead").join("OK Computer");
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<PathBuf> = (1..=3).map(|i| dir.join(format!("0{i}.mp3"))).collect();
    for f in &files {
        std::fs::write(f, b"mp3").unwrap();
    }
    r.have.0.store(true, Ordering::SeqCst);
    *r.have.1.lock().unwrap() = files.clone();
    files
}

fn flac_rig(container: &'static str) -> Rig {
    let mut r = rig();
    r.music = r.music.clone().with_slskd_verify(Arc::new(FakeProbe {
        ms: 3_203_000 / 12,
        container,
    }));
    connect(&r);
    r
}

#[tokio::test]
async fn a_lossless_folder_replaces_a_lossy_album_and_the_old_files_wait_in_quarantine() {
    let r = flac_rig("flac");
    let old = lossy_in_library(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    // The album is "in the library", yet the request is not finished: it is an upgrade.
    assert_eq!((run.adopted, run.grabbed, run.finished), (1, 1, 0));
    assert_eq!(state(&r, id), RequestState::Processing);
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "Radiohead - OK Computer");
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    // The old files are in the quarantine, with the reason, not deleted.
    assert!(old.iter().all(|f| !f.exists()));
    let q = r.music.quarantine_list(&r.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(
        (q[0].reason.as_str(), q[0].note.as_str(), q[0].files),
        ("replaced_by_flac", "ersetzt durch FLAC", 3)
    );
    let held = r.downloads.join("Swiftly Quarantine").join(&q[0].id);
    assert!(held.join("01.mp3").exists());
    // The library still shows only the lossy rows: the request keeps waiting, the files stay.
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 0);
    assert_eq!(state(&r, id), RequestState::Processing);
    assert!(held.is_dir());
    // The scan brought the FLAC files in: done, and the old files are thrown away.
    *r.have.1.lock().unwrap() = vec![PathBuf::from("/m/Radiohead/OK Computer/01.flac")];
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    assert!(r.music.quarantine_list(&r.admin).unwrap().is_empty());
    assert!(!held.exists());
}

#[tokio::test]
async fn an_upgrade_looks_for_flac_only_and_a_failed_check_leaves_the_old_files() {
    // An MP3-only answer finds nothing to upgrade with.
    let r = flac_rig("flac");
    let old = lossy_in_library(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_short_mp3_ok.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 0));
    assert_eq!(state(&r, id), RequestState::Processing);
    assert!(old.iter().all(|f| f.exists()));

    // The folder claims FLAC but fails the check: quarantined as a fake, old files untouched.
    let r = flac_rig("mp3");
    let old = lossy_in_library(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "Radiohead - OK Computer");
    r.music.slskd_run().await.unwrap();
    let q = r.music.quarantine_list(&r.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].reason, "fake_format");
    assert!(old.iter().all(|f| f.exists()));
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn without_the_check_or_a_lossy_copy_the_request_behaves_as_before() {
    // No verify wired: no upgrade, the request finishes at once as ever.
    let r = rig();
    connect(&r);
    lossy_in_library(&r);
    let id = request(&r);
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);

    // A lossless copy in the library is no upgrade either.
    let r = flac_rig("flac");
    *r.have.1.lock().unwrap() = vec![PathBuf::from("/m/a/01.flac")];
    r.have.0.store(true, Ordering::SeqCst);
    let id = request(&r);
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
}

// ---- single tracks ----

fn song_file(path: &str, size: u64, length: Option<u32>) -> SearchFile {
    SearchFile {
        filename: path.into(),
        size,
        length,
        bit_rate: Some(900),
        bit_depth: Some(16),
        sample_rate: Some(44100),
        vbr: None,
    }
}

fn peer(user: &str, files: Vec<SearchFile>) -> PeerResponse {
    PeerResponse {
        username: user.into(),
        upload_speed: 1_000_000,
        queue_length: 0,
        free_slot: true,
        files,
        locked: Vec::new(),
    }
}

fn track_target() -> TrackTarget {
    TrackTarget {
        title: "Karma Police".into(),
        artist: Some("Radiohead".into()),
        length_ms: 264_000,
    }
}

const MB: u64 = 1024 * 1024;

#[test]
fn golden_a_track_takes_one_file_that_is_the_song() {
    let ok = "@@a\\Music\\Radiohead\\1997 - OK Computer\\06 - Karma Police.flac";
    let responses = vec![
        // The live version, another length, the wrong artist, a too big and a tiny file.
        peer(
            "bob",
            vec![song_file(
                "@@b\\Radiohead\\Live\\06 - Karma Police (Live).flac",
                30 * MB,
                Some(264),
            )],
        ),
        peer(
            "carol",
            vec![song_file(
                "@@c\\Radiohead\\OK Computer\\Karma Police.flac",
                30 * MB,
                Some(400),
            )],
        ),
        peer(
            "dave",
            vec![song_file(
                "@@d\\Somebody Else\\Hits\\Karma Police.flac",
                30 * MB,
                Some(264),
            )],
        ),
        peer(
            "erin",
            vec![
                song_file("@@e\\Radiohead\\Karma Police.flac", 300 * MB, Some(264)),
                song_file("@@e\\Radiohead\\Karma Police (1).flac", 1000, Some(264)),
            ],
        ),
        // A low bit rate MP3 is no match, a 320 MP3 is (but loses to the FLAC).
        peer(
            "frank",
            vec![SearchFile {
                bit_rate: Some(128),
                ..song_file("@@f\\Radiohead\\Karma Police.mp3", 5 * MB, Some(264))
            }],
        ),
        peer(
            "gina",
            vec![SearchFile {
                bit_rate: Some(320),
                ..song_file("@@g\\Radiohead\\Karma Police.mp3", 10 * MB, Some(264))
            }],
        ),
        peer("alice", vec![song_file(ok, 30 * MB, Some(264))]),
    ];
    let o = rank_track(&responses, &track_target(), &Rules::default(), &|_| false);
    let names: Vec<(&str, usize, Quality)> = o
        .picks
        .iter()
        .map(|p| (p.username.as_str(), p.files.len(), p.quality))
        .collect();
    assert_eq!(
        names,
        vec![("alice", 1, Quality::Flac), ("gina", 1, Quality::Mp3)]
    );
    assert_eq!(o.picks[0].files[0], (ok.to_owned(), 30 * MB));
    let r = o.rejected;
    assert_eq!((r.wrong_name, r.wrong_length, r.wrong_size), (2, 1, 2));
    assert_eq!(r.wrong_format, 1);
    let (code, why) = why_not_track(&o);
    assert_eq!(code, "no_match");
    assert!(why.contains("another name or version"), "{why}");
    // Nothing answered at all.
    let none = rank_track(&[], &track_target(), &Rules::default(), &|_| false);
    assert_eq!(
        why_not_track(&none),
        ("no_results", "Soulseek found nothing for this track".into())
    );
}

#[test]
fn a_track_with_no_known_length_ranks_below_a_checked_one_and_banned_peers_are_skipped() {
    let a = peer(
        "alice",
        vec![song_file(
            "@@a\\Radiohead\\Karma Police.flac",
            30 * MB,
            None,
        )],
    );
    let b = peer(
        "bob",
        vec![song_file(
            "@@b\\Radiohead\\Karma Police.flac",
            30 * MB,
            Some(264),
        )],
    );
    let o = rank_track(
        &[a.clone(), b.clone()],
        &track_target(),
        &Rules::default(),
        &|_| false,
    );
    assert_eq!(o.picks[0].username, "bob");
    let o = rank_track(&[a, b], &track_target(), &Rules::default(), &|u| u == "bob");
    assert_eq!(o.picks.len(), 1);
    assert_eq!(o.rejected.banned, 1);
}

fn one_song(mbid: &str) -> NewMusicRequest {
    NewMusicRequest {
        kind: MusicRequestKind::Track,
        mbid: mbid.into(),
        title: "Karma Police".into(),
        artist: Some("Radiohead".into()),
    }
}

fn track_request(r: &Rig, mbid: &str) -> Id {
    let q = r.music.create(&r.admin, one_song(mbid)).unwrap();
    assert_eq!(q.state, RequestState::Approved);
    q.id
}

fn karma_answer(r: &Rig) {
    r.slskd.0.lock().unwrap().answers.push_back(Ok(vec![peer(
        "alice",
        vec![song_file(
            "@@a\\Music\\Radiohead\\1997 - OK Computer\\06 - Karma Police.flac",
            30 * MB,
            Some(264),
        )],
    )]));
}

#[tokio::test]
async fn a_track_request_grabs_one_file() {
    let r = rig();
    connect(&r);
    let id = track_request(&r, SONG);
    karma_answer(&r);
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.adopted, run.searched, run.grabbed), (1, 1, 1));
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(
        r.slskd.0.lock().unwrap().searches,
        vec!["radiohead karma police"]
    );
    assert_eq!(
        r.slskd.0.lock().unwrap().enqueues,
        vec![("alice".to_owned(), 1)]
    );
    assert!(note(&r, id).contains("Downloading 1 files (flac) from alice"));
}

#[tokio::test]
async fn a_track_the_library_has_is_available_at_once() {
    let r = rig();
    connect(&r);
    r.have.0.store(true, Ordering::SeqCst);
    let id = track_request(&r, SONG);
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    assert_eq!(r.slskd.searches(), 0, "no search for what is already there");
    assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());
}

#[tokio::test]
async fn a_finished_track_lands_in_the_album_folder_and_never_overwrites() {
    let r = rig();
    connect(&r);
    let id = track_request(&r, SONG);
    karma_answer(&r);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!(run.imported, 1);
    let dest = r
        .root
        .join("Swiftly Import")
        .join("Radiohead - OK Computer");
    assert!(dest.join("06 - Karma Police.flac").exists());
    assert!(
        !dest.join("cover.jpg").exists(),
        "a single track brings no cover along"
    );
    assert_eq!(*r.ingest.0.lock().unwrap(), vec![dest.clone()]);
    assert_eq!(state(&r, id), RequestState::Processing);
    // A second request whose file has the same name goes into the same folder next to it.
    let id2 = track_request(&r, SONG2);
    karma_answer(&r);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    r.music.slskd_run().await.unwrap();
    assert!(dest.join("06 - Karma Police.flac").exists());
    assert!(dest.join("06 - Karma Police (2).flac").exists());
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 2);
    assert_eq!(state(&r, id2), RequestState::Processing);
    // Once the library holds the recording, the request is available.
    r.have.0.store(true, Ordering::SeqCst);
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
}

struct TaggedProbe {
    ms: i64,
    title: &'static str,
}
impl engine_domain::HeaderProbe for TaggedProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }
    fn probe(
        &self,
        _: &std::path::Path,
        _: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        Ok(engine_domain::Tier1Info {
            container: "flac".into(),
            duration_ms: Some(self.ms),
            bitrate: None,
            streams: vec![],
            tags: Some(engine_domain::MusicTags {
                title: Some(self.title.into()),
                ..engine_domain::MusicTags::default()
            }),
        })
    }
}

async fn checked_track(ms: i64, title: &'static str) -> (Rig, Id) {
    let mut r = rig();
    r.music = r
        .music
        .clone()
        .with_slskd_verify(Arc::new(TaggedProbe { ms, title }));
    connect(&r);
    let id = track_request(&r, SONG);
    karma_answer(&r);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    r.music.slskd_run().await.unwrap();
    (r, id)
}

#[tokio::test]
async fn a_downloaded_track_is_checked_by_length_and_title_tag() {
    // The right song passes.
    let (ok, _) = checked_track(264_000, "Karma Police").await;
    assert_eq!(ok.ingest.0.lock().unwrap().len(), 1);
    assert!(ok.music.quarantine_list(&ok.admin).unwrap().is_empty());
    // Another length: quarantine, nothing enters the library.
    let (long, id) = checked_track(400_000, "Karma Police").await;
    let q = long.music.quarantine_list(&long.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].reason, "wrong_length");
    assert!(long.ingest.0.lock().unwrap().is_empty());
    assert!(!long.root.join("Swiftly Import").exists());
    assert_eq!(state(&long, id), RequestState::Processing);
    // Another song under the right name.
    let (other, _) = checked_track(264_000, "Paranoid Android").await;
    let q = other.music.quarantine_list(&other.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].reason, "wrong_track");
    assert!(other.ingest.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn with_slskd_on_a_track_goes_there_even_while_lidarr_is_the_main_backend() {
    let r = rig();
    let music = r.music.clone().with_lidarr(
        Arc::new(HttpLidarrConnector),
        Seal::new(b"test-master-key"),
        Arc::clone(&r.have) as Arc<dyn MusicAvailabilityRepo>,
    );
    music
        .lidarr_save(
            &r.admin,
            serde_json::from_value(serde_json::json!({
                "url": "http://192.168.1.5:8686", "apiKey": "lidarr-key-1234567890",
                "qualityProfileId": 1, "metadataProfileId": 2, "rootFolder": "/music"
            }))
            .unwrap(),
        )
        .unwrap();
    connect(&r);
    let album = request(&r);
    let track = track_request(&r, SONG);
    karma_answer(&r);
    let run = music.slskd_run().await.unwrap();
    assert_eq!(run.adopted, 1, "only the track; Lidarr keeps the album");
    assert_eq!(state(&r, album), RequestState::Approved);
    assert_eq!(state(&r, track), RequestState::Processing);
}

#[tokio::test]
async fn an_unknown_recording_waits_in_the_wanted_list_with_the_reason() {
    let r = rig();
    connect(&r);
    let id = track_request(&r, "b1a9c0e9-d987-4042-ae91-78d6a3267d99");
    r.music.slskd_run().await.unwrap();
    let w = r.music.wanted_list(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str()),
        ("wanted", "no_tracklist")
    );
    assert_eq!(r.slskd.searches(), 0);
    assert_eq!(state(&r, id), RequestState::Processing);
}

// ---- one order, one download ----

const TWO: &str = "search_flac_and_mp3_prefer_flac.json";

fn users(r: &Rig) -> Vec<String> {
    let c = r.slskd.0.lock().unwrap();
    c.enqueues.iter().map(|(u, _)| u.clone()).collect()
}

fn stage(r: &Rig) -> (&'static str, String) {
    let w = r.music.wanted_list(&r.admin).unwrap();
    (w[0].stage, w[0].reason.clone())
}

/// A download somebody started in slskd by hand: every file the peer offers.
fn foreign(r: &Rig, fixture: &str, user: &str, status: TransferStatus) {
    let all = responses(fixture);
    let peer = all.iter().find(|p| p.username == user).unwrap();
    let mut c = r.slskd.0.lock().unwrap();
    for (i, f) in peer.files.iter().enumerate() {
        c.transfers.push(Transfer {
            id: format!("hand-{user}-{i}"),
            username: user.into(),
            filename: f.filename.clone(),
            size: f.size,
            bytes: 0,
            status: status.clone(),
        });
    }
}

#[tokio::test]
async fn a_lost_answer_is_looked_up_and_never_ordered_again() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd
        .0
        .lock()
        .unwrap()
        .orders
        .push_back(Order::AnswerLost);
    r.slskd.answer(TWO);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    for _ in 0..4 {
        advance(&r, MIN);
        r.music.slskd_run().await.unwrap();
    }
    assert_eq!(
        users(&r),
        ["erin"],
        "one order, whatever became of the answer"
    );
    assert_eq!(stage(&r).0, "downloading");
    // The transfers are ours by id now: the delete ends them.
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
}

#[tokio::test]
async fn an_order_that_never_arrived_is_sent_again_after_a_moment() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd
        .0
        .lock()
        .unwrap()
        .orders
        .push_back(Order::NeverArrived);
    r.slskd.answer(TWO);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    advance(&r, MIN);
    r.music.slskd_run().await.unwrap();
    assert_eq!(users(&r).len(), 1, "it may still be on its way");
    advance(&r, 2 * MIN);
    r.music.slskd_run().await.unwrap();
    assert_eq!(users(&r), ["erin", "erin"], "nobody is sent away for it");
    assert_eq!(stage(&r).0, "downloading");
}

#[tokio::test]
async fn a_restart_in_the_middle_of_the_search_or_the_order_downloads_once() {
    let mut r = rig();
    connect(&r);
    request(&r);
    let moment = std::time::Duration::from_millis(50);
    r.slskd.0.lock().unwrap().slow_search = true;
    r.slskd.answer(TWO);
    {
        // Killed while slskd searches.
        let mut run = Box::pin(r.music.slskd_run());
        assert!(still_running(&mut run).await);
    }
    assert_eq!((r.slskd.searches(), users(&r).len()), (1, 0));
    restart(&mut r);
    // Killed again: slskd has the order, its answer never came.
    r.slskd.0.lock().unwrap().slow_search = false;
    r.slskd.0.lock().unwrap().orders.push_back(Order::Hangs);
    r.slskd.answer(TWO);
    assert!(
        tokio::time::timeout(moment, r.music.slskd_run())
            .await
            .is_err()
    );
    restart(&mut r);
    r.slskd.answer(TWO);
    for _ in 0..4 {
        r.music.slskd_run().await.unwrap();
        advance(&r, MIN);
    }
    assert_eq!(users(&r), ["erin"]);
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "OK Computer");
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
}

/// Polls a future once; `true` while it is not done.
async fn still_running<F: Future + Unpin>(f: &mut F) -> bool {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::pin::Pin::new(&mut *f).poll(cx).is_pending())
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn a_request_deleted_while_its_order_is_on_the_way_leaves_nothing_running() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.0.lock().unwrap().orders.push_back(Order::Slow);
    r.slskd.answer(TWO);
    let (run, del) = tokio::join!(r.music.slskd_run(), async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        r.music.delete_and_stop(&r.admin, id).await
    });
    run.unwrap();
    del.unwrap();
    assert_eq!(users(&r), ["erin"]);
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
}

#[tokio::test]
async fn a_request_deleted_during_the_search_is_not_ordered_any_more() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.0.lock().unwrap().slow_search = true;
    r.slskd.answer(TWO);
    let (run, del) = tokio::join!(r.music.slskd_run(), r.music.delete_and_stop(&r.admin, id));
    run.unwrap();
    del.unwrap();
    assert_eq!(r.slskd.searches(), 1);
    assert!(users(&r).is_empty());
}

#[tokio::test]
async fn a_download_deleted_while_slskd_is_away_is_stopped_when_it_is_back() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    r.slskd.0.lock().unwrap().away = true;
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(r.music.get(&r.admin, id).is_err(), "gone at once");
    r.music.slskd_run().await.unwrap();
    assert!(!r.slskd.0.lock().unwrap().transfers.is_empty());
    r.slskd.0.lock().unwrap().away = false;
    r.music.slskd_run().await.unwrap();
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
}

#[tokio::test]
async fn an_offline_or_refusing_user_is_passed_over_at_once() {
    // The words of slskd 0.26, once in plain text as it sends them, once lost on the way.
    for text in ["User erin appears to be offline", ""] {
        let r = rig();
        connect(&r);
        request(&r);
        r.slskd
            .0
            .lock()
            .unwrap()
            .orders
            .push_back(Order::Refused(500, text));
        r.slskd.answer(TWO);
        assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
        assert_eq!(users(&r), ["erin", "dave"], "{text:?}");
        assert_eq!(stage(&r).0, "downloading");
    }
}

#[tokio::test]
async fn an_order_taken_in_part_is_undone_and_the_next_user_is_asked() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.0.lock().unwrap().orders.push_back(Order::Part(3));
    r.slskd.answer(TWO);
    assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
    assert_eq!(users(&r), ["erin", "dave"]);
    let c = r.slskd.0.lock().unwrap();
    assert!(c.transfers.iter().all(|t| t.username == "dave"));
    assert!(c.cancels.iter().all(|i| i.starts_with("t1-")));
}

#[tokio::test]
async fn a_download_somebody_else_started_is_never_touched() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    // The same album from the same user (erin, the best pick) runs already by hand, and one
    // from dave ran before.
    foreign(&r, TWO, "erin", TransferStatus::InProgress);
    foreign(&r, TWO, "dave", TransferStatus::Failed("Cancelled".into()));
    r.slskd.answer(TWO);
    assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
    assert_eq!(
        users(&r),
        ["dave"],
        "erin is busy with somebody else's order"
    );
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let c = r.slskd.0.lock().unwrap();
    assert!(c.cancels.iter().all(|i| i.starts_with("t1-")));
    assert!(!c.transfers.is_empty());
    assert!(c.transfers.iter().all(|t| t.id.starts_with("hand-")));
    assert!(
        c.transfers
            .iter()
            .filter(|t| t.username == "erin")
            .all(|t| t.status == TransferStatus::InProgress)
    );
}

#[tokio::test]
async fn files_that_were_there_before_stay_when_the_album_is_imported_or_deleted() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    // Somebody's own half file, whole file and cover in the folder slskd uses for the album.
    write_half_done(&r);
    let dir = r.downloads.join("1997 - OK Computer");
    std::fs::write(dir.join("cover.jpg"), b"jpg").unwrap();
    let before = || {
        [
            "01 - Airbag.flac",
            "02 - Paranoid Android.flac",
            "cover.jpg",
        ]
        .iter()
        .all(|n| dir.join(n).exists())
    };
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(before(), "deleting leaves them");
    // Asked for again and imported: what is not ours is copied.
    request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    let list = r.slskd.0.lock().unwrap().transfers.clone();
    for t in list {
        let p = dir.join(t.filename.rsplit('\\').next().unwrap());
        let f = std::fs::File::create(p).unwrap();
        f.set_len(t.size).unwrap();
    }
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    assert!(before(), "importing leaves them");
    assert!(!dir.join("03 - Subterranean Homesick Alien.flac").exists());
    let got = r.ingest.0.lock().unwrap()[0].clone();
    assert!(got.join("01 - Airbag.flac").exists() && got.join("cover.jpg").exists());
}

#[tokio::test]
async fn a_finished_download_that_waits_for_the_import_stays_when_the_request_is_deleted() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let n = std::fs::read_dir(r.downloads.join("1997 - OK Computer"))
        .unwrap()
        .count();
    assert_eq!(n, 13, "12 tracks and the cover");
    let c = r.slskd.0.lock().unwrap();
    assert!(c.cancels.is_empty(), "nothing runs, nothing is cancelled");
}

#[tokio::test]
async fn an_imported_album_stays_in_the_music_folder_when_the_request_is_deleted() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "OK Computer");
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    let dest = r.ingest.0.lock().unwrap()[0].clone();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    r.music.slskd_run().await.unwrap();
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 13);
}

#[tokio::test]
async fn an_order_nobody_can_tell_apart_is_left_alone_and_the_admin_is_told() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd
        .0
        .lock()
        .unwrap()
        .orders
        .push_back(Order::AnswerLost);
    r.slskd.answer(TWO);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    // Somebody ordered the same files from the same user in the same moment.
    foreign(&r, TWO, "erin", TransferStatus::Waiting);
    for _ in 0..4 {
        advance(&r, MIN);
        r.music.slskd_run().await.unwrap();
    }
    assert_eq!(users(&r), ["erin"]);
    assert!(note(&r, id).contains("more than once"), "{}", note(&r, id));
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    advance(&r, 5 * MIN);
    r.music.slskd_run().await.unwrap();
    let c = r.slskd.0.lock().unwrap();
    assert!(c.cancels.is_empty());
    assert_eq!(c.transfers.len(), 24);
}

#[tokio::test]
async fn client_reads_the_reason_of_an_error_in_plain_text_or_as_a_json_string() {
    let words = "User ann appears to be offline";
    for body in [words.to_owned(), format!("\"{words}\"")] {
        let t =
            MockTransport::new().route_method(Method::Post, "/transfers/downloads/ann", 500, &body);
        let c = SlskdClient::new(t, base(), KEY);
        let e = c.enqueue("ann", &[("a\\01.flac".into(), 1)]).await;
        assert_eq!(e, Err(ArrError::Http(500, words.into())));
    }
}

// ---- the way into the library ----

/// The albums in the import folder, hidden ones too, with how many files each holds.
fn albums(r: &Rig) -> Vec<(String, usize)> {
    let mut v: Vec<_> = std::fs::read_dir(r.root.join("Swiftly Import"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name, std::fs::read_dir(e.path()).unwrap().count())
        })
        .collect();
    v.sort();
    v
}

/// Twelve tracks and the cover.
fn whole() -> Vec<(String, usize)> {
    vec![("Radiohead - OK Computer (1997)".into(), 13)]
}

/// The album lies finished in slskd's folder.
async fn loaded(r: &Rig) -> Id {
    let id = request(r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(r, "1997 - OK Computer");
    id
}

/// Rounds of the next hours; every search would find the album again.
async fn later(r: &Rig) {
    for _ in 0..3 {
        advance(r, 60 * MIN);
        r.slskd.answer("search_flac_complete.json");
        r.music.slskd_run().await.unwrap();
    }
}

/// A round in which the engine stops when it asks for the scan.
async fn crash_at_the_scan(r: &mut Rig) {
    r.ingest.1.store(true, Ordering::SeqCst);
    let dying = r.music.clone();
    let run = tokio::spawn(async move { dying.slskd_run().await }).await;
    assert!(run.is_err());
    restart(r);
}

fn mode(p: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn a_stop_before_slskds_list_is_cleared_loads_nothing_again() {
    let mut r = rig();
    connect(&r);
    loaded(&r).await;
    r.slskd.0.lock().unwrap().hang_cancel = true;
    let wait = std::time::Duration::from_millis(500);
    let cut = tokio::time::timeout(wait, r.music.slskd_run()).await;
    assert!(cut.is_err());
    assert_eq!(albums(&r), whole());
    restart(&mut r);
    later(&r).await;
    assert_eq!(stage(&r).0, "imported");
    assert_eq!(albums(&r), whole());
    assert_eq!(users(&r), ["alice"], "one order");
    assert_eq!(r.ingest.0.lock().unwrap().len(), 1);
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
}

#[tokio::test]
async fn a_stop_before_the_import_is_saved_loads_nothing_again_and_scans() {
    let mut r = rig();
    connect(&r);
    loaded(&r).await;
    crash_at_the_scan(&mut r).await;
    later(&r).await;
    assert_eq!(stage(&r).0, "imported");
    assert_eq!(albums(&r), whole());
    assert_eq!(users(&r), ["alice"], "one order");
    assert_eq!(r.ingest.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_import_the_disk_refuses_waits_with_a_note_and_goes_on_later() {
    let r = rig();
    connect(&r);
    let id = loaded(&r).await;
    mode(&r.root, 0o555);
    r.music.slskd_run().await.unwrap();
    assert!(note(&r, id).contains("denied"), "{}", note(&r, id));
    assert_eq!(stage(&r), ("downloading", "import_waits".into()));
    // The others go on meanwhile.
    karma_answer(&r);
    let song = track_request(&r, SONG);
    r.music.slskd_run().await.unwrap();
    assert!(note(&r, song).contains("Downloading"));
    mode(&r.root, 0o755);
    advance(&r, 60 * MIN);
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    assert_eq!(albums(&r), whole());
    assert!(!r.downloads.join("1997 - OK Computer").exists());
}

/// An import folder in the bare mount point would make the whole library look deleted.
#[tokio::test]
async fn an_import_waits_while_the_disk_of_the_library_is_away() {
    let r = rig();
    connect(&r);
    loaded(&r).await;
    r.ingest.2.store(true, Ordering::SeqCst);
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 0);
    assert_eq!(stage(&r), ("downloading", "import_waits".into()));
    assert!(!r.root.join("Swiftly Import").exists());
    r.ingest.2.store(false, Ordering::SeqCst);
    advance(&r, 60 * MIN);
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    assert_eq!(albums(&r), whole());
}

#[tokio::test]
async fn a_download_that_vanishes_before_it_is_taken_over_goes_to_the_next_user() {
    let r = rig();
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "OK Computer");
    mode(&r.root, 0o555);
    r.music.slskd_run().await.unwrap();
    mode(&r.root, 0o755);
    std::fs::remove_dir_all(r.downloads.join("OK Computer")).unwrap();
    advance(&r, 5 * MIN);
    r.music.slskd_run().await.unwrap();
    assert_eq!(stage(&r), ("wanted", "import_failed".into()));
    assert!(albums(&r).is_empty());
    advance(&r, 31 * MIN);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    assert_eq!(users(&r), ["erin", "dave"]);
}

#[tokio::test]
async fn a_request_deleted_while_its_import_waits_leaves_the_download_and_no_half_album() {
    let r = rig();
    connect(&r);
    let id = loaded(&r).await;
    let dir = r.downloads.join("1997 - OK Computer");
    let files = std::fs::read_dir(&dir).unwrap().count();
    mode(&r.root, 0o555);
    r.music.slskd_run().await.unwrap();
    mode(&r.root, 0o755);
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    advance(&r, 60 * MIN);
    r.music.slskd_run().await.unwrap();
    assert!(albums(&r).is_empty());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), files);
}

#[tokio::test]
async fn an_upgrade_keeps_the_old_files_until_the_new_ones_are_in_place_also_after_a_stop() {
    let mut r = flac_rig("flac");
    let old = lossy_in_library(&r);
    loaded(&r).await;
    mode(&r.root, 0o555);
    r.music.slskd_run().await.unwrap();
    assert!(old.iter().all(|f| f.exists()), "nothing new is there yet");
    assert!(r.music.quarantine_list(&r.admin).unwrap().is_empty());
    mode(&r.root, 0o755);
    advance(&r, 60 * MIN);
    r.ingest.1.store(true, Ordering::SeqCst);
    let dying = r.music.clone();
    let run = tokio::spawn(async move { dying.slskd_run().await }).await;
    assert!(run.is_err());
    assert_eq!(albums(&r), whole());
    r.music = engine(&r.store, &r.clock, &r.slskd, &r.have, &r.ingest).with_slskd_verify(Arc::new(
        FakeProbe {
            ms: 3_203_000 / 12,
            container: "flac",
        },
    ));
    later(&r).await;
    assert_eq!(albums(&r), whole());
    assert_eq!(users(&r), ["alice"], "one order");
    assert!(old.iter().all(|f| !f.exists()));
    let q = r.music.quarantine_list(&r.admin).unwrap();
    assert_eq!((q.len(), q[0].files), (1, 3), "one folder with all of them");
}

#[tokio::test]
async fn a_track_is_taken_over_once_when_the_engine_stops_before_it_is_saved() {
    let mut r = rig();
    connect(&r);
    track_request(&r, SONG);
    karma_answer(&r);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    crash_at_the_scan(&mut r).await;
    for _ in 0..3 {
        advance(&r, 60 * MIN);
        karma_answer(&r);
        r.music.slskd_run().await.unwrap();
    }
    assert_eq!(stage(&r).0, "imported");
    assert_eq!(users(&r), ["alice"], "one order");
    let a = albums(&r);
    assert_eq!((a.len(), a[0].1), (1, 1), "{a:?}");
}

// ---- one album, one download, whatever service has it ----

/// The engine starts again, now with Usenet and Lidarr beside slskd.
fn restart_with_all(r: &mut Rig, net: &Net, lidarr: &MockLidarr) {
    restart(r);
    let have = Arc::clone(&r.have) as Arc<dyn MusicAvailabilityRepo>;
    r.music = r
        .music
        .clone()
        .with_usenet(
            Arc::new(net.clone()),
            Arc::new(net.clone()),
            Seal::new(b"test-master-key"),
            Arc::clone(&have),
            Arc::new(Albums),
            Arc::clone(&r.ingest) as Arc<dyn ImportTrigger>,
        )
        .with_lidarr(
            Arc::new(lidarr.clone()),
            Seal::new(b"test-master-key"),
            have,
        );
}

fn usenet_input(r: &Rig) -> UsenetInput {
    UsenetInput {
        prowlarr_url: "http://192.168.1.5:9696".into(),
        prowlarr_api_key: Some("prowlarr-key".into()),
        sab_url: "http://192.168.1.5:8080".into(),
        sab_api_key: Some("sab-key".into()),
        complete_dir: r.work.join("complete").to_string_lossy().into_owned(),
        category: None,
        formats: None,
        after_tries: None,
        enabled: None,
    }
}

async fn next_round(r: &Rig) {
    advance(r, 25 * 60 * MIN);
    r.music.backends_run().await.unwrap();
}

#[tokio::test]
async fn lidarr_gets_an_album_only_once_slskd_has_ended_its_download() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    let id = still_loading(&r).await;
    restart_with_all(&mut r, &net, &lidarr);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let id = request(&r);
    next_round(&r).await;
    restart_with_all(&mut r, &net, &lidarr);
    next_round(&r).await;
    let added = || lidarr.0.lock().unwrap().added_albums.len();
    assert_eq!(added(), 0);
    assert_eq!(state(&r, id), RequestState::Approved);
    assert!(note(&r, id).contains("slskd has not ended"));
    r.slskd.0.lock().unwrap().stubborn = false;
    next_round(&r).await;
    assert_eq!(added(), 1);
}

#[tokio::test]
async fn slskd_and_lidarr_get_an_album_only_once_sabnzbd_has_ended_its_download() {
    for by_lidarr in [false, true] {
        let mut r = rig();
        let (net, lidarr) = (Net::default(), MockLidarr::default());
        net.w().complete = r.work.join("complete");
        std::fs::create_dir_all(r.work.join("complete")).unwrap();
        restart_with_all(&mut r, &net, &lidarr);
        r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
        let id = request(&r);
        r.music.backends_run().await.unwrap();
        assert_eq!(net.w().orders, 1);
        net.w().stubborn = "SABnzbd_nzo_1";
        r.music.delete_and_stop(&r.admin, id).await.unwrap();
        if by_lidarr {
            r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
        } else {
            connect(&r);
            r.slskd.answer(TWO);
        }
        let id = request(&r);
        next_round(&r).await;
        restart_with_all(&mut r, &net, &lidarr);
        next_round(&r).await;
        let loads = || (users(&r).len(), lidarr.0.lock().unwrap().added_albums.len());
        assert_eq!(loads(), (0, 0));
        assert!(note(&r, id).contains("SABnzbd has not ended"));
        net.w().stubborn = "";
        next_round(&r).await;
        next_round(&r).await;
        assert_eq!(loads(), if by_lidarr { (0, 1) } else { (1, 0) });
        assert_eq!(net.w().orders, 1);
    }
}

#[tokio::test]
async fn a_removed_slskd_holds_no_album_back_but_one_that_is_off_or_away_does() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    let id = still_loading(&r).await;
    restart_with_all(&mut r, &net, &lidarr);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let id = request(&r);
    let added = || lidarr.0.lock().unwrap().added_albums.len();
    let off = SlskdInput {
        enabled: Some(false),
        ..input(&r)
    };
    r.music.slskd_save(&r.admin, off).unwrap();
    next_round(&r).await;
    assert_eq!(added(), 0, "switched off, it may still load");
    connect(&r);
    r.slskd.0.lock().unwrap().away = true;
    next_round(&r).await;
    assert_eq!(added(), 0, "away, it may still load");

    r.music.slskd_delete(&r.admin).unwrap();
    next_round(&r).await;
    assert_eq!(added(), 1);
    assert_eq!(state(&r, id), RequestState::Processing);

    // Connected again, it still ends the old download, whose ids are known, and loads nothing.
    {
        let mut c = r.slskd.0.lock().unwrap();
        (c.away, c.stubborn) = (false, false);
        assert!(!c.transfers.is_empty());
    }
    connect(&r);
    next_round(&r).await;
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());
    assert_eq!((users(&r), added()), (vec!["erin".to_owned()], 1));
}

#[tokio::test]
async fn a_new_slskd_connection_never_touches_downloads_whose_ids_were_not_saved() {
    for deleted in [true, false] {
        let r = rig();
        connect(&r);
        let id = request(&r);
        let lost = Order::AnswerLost;
        r.slskd.0.lock().unwrap().orders.push_back(lost);
        r.slskd.answer(TWO);
        r.music.slskd_run().await.unwrap();
        r.slskd.0.lock().unwrap().away = true;
        if deleted {
            r.music.delete_and_stop(&r.admin, id).await.unwrap();
        }
        r.music.slskd_delete(&r.admin).unwrap();
        // Meanwhile somebody loads the same files by hand.
        let listed = {
            let mut c = r.slskd.0.lock().unwrap();
            c.away = false;
            for (n, t) in c.transfers.iter_mut().enumerate() {
                t.id = format!("by-hand-{n}");
                t.status = TransferStatus::InProgress;
            }
            c.transfers.len()
        };
        assert!(listed > 0);
        connect(&r);
        for _ in 0..3 {
            next_round(&r).await;
        }
        if !deleted {
            assert_eq!(stage(&r).0, "wanted", "searched again");
            r.music.delete_and_stop(&r.admin, id).await.unwrap();
            next_round(&r).await;
        }
        let c = r.slskd.0.lock().unwrap();
        assert!(c.cancels.is_empty(), "{:?}", c.cancels);
        assert_eq!(c.transfers.len(), listed);
    }
}

#[tokio::test]
async fn a_removed_sabnzbd_holds_no_album_back_but_a_switched_off_one_does() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    assert_eq!(net.w().orders, 1);
    net.w().stubborn = "SABnzbd_nzo_1";
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let id = request(&r);
    let off = UsenetInput {
        enabled: Some(false),
        ..usenet_input(&r)
    };
    r.music.usenet_save(&r.admin, off).unwrap();
    next_round(&r).await;
    let added = || lidarr.0.lock().unwrap().added_albums.len();
    assert_eq!(added(), 0, "switched off, it may still load");
    r.music.usenet_delete(&r.admin).unwrap();
    next_round(&r).await;
    assert_eq!(added(), 1);
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn an_album_a_removed_slskd_worked_on_waits_for_the_next_service_and_goes_there() {
    for loads in [false, true] {
        let mut r = rig();
        let (net, lidarr) = (Net::default(), MockLidarr::default());
        let id = if loads {
            connect(&r);
            let id = request(&r);
            r.slskd.answer(TWO);
            r.music.slskd_run().await.unwrap();
            assert_eq!(stage(&r).0, "downloading");
            id
        } else {
            still_loading(&r).await
        };
        restart_with_all(&mut r, &net, &lidarr);
        r.music.slskd_delete(&r.admin).unwrap();
        next_round(&r).await;
        assert_eq!(state(&r, id), RequestState::Processing);
        assert_eq!(r.music.wanted_list(&r.admin).unwrap().len(), 1);

        r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
        let added = || lidarr.0.lock().unwrap().added_albums.len();
        next_round(&r).await;
        next_round(&r).await;
        assert_eq!(added(), 1, "loads: {loads}");
        assert_eq!(state(&r, id), RequestState::Processing);
        assert!(r.music.wanted_list(&r.admin).unwrap().is_empty());

        // Connected again, slskd ends the old download and loads nothing.
        r.slskd.0.lock().unwrap().stubborn = false;
        foreign(&r, TWO, "erin", TransferStatus::InProgress);
        let by_hand = r
            .slskd
            .0
            .lock()
            .unwrap()
            .transfers
            .iter()
            .filter(|t| t.id.starts_with("hand-"))
            .count();
        connect(&r);
        next_round(&r).await;
        let left = r.slskd.0.lock().unwrap().transfers.clone();
        assert!(left.iter().all(|t| t.id.starts_with("hand-")));
        assert_eq!(left.len(), by_hand, "downloads by hand go on");
        assert_eq!((users(&r).len(), added()), (1, 1));
    }
}

/// Nobody could end the old download once the key is gone, and the album would come twice.
#[tokio::test]
async fn removing_slskd_or_sabnzbd_beside_another_service_ends_their_own_downloads_at_once() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    connect(&r);
    let id = request(&r);
    r.slskd.answer(TWO);
    r.music.backends_run().await.unwrap();
    r.slskd.running(10);
    foreign(&r, TWO, "erin", TransferStatus::InProgress);
    let all = || r.slskd.0.lock().unwrap().transfers.clone();
    let by_hand = all().iter().filter(|t| t.id.starts_with("hand-")).count();
    assert!(by_hand > 0 && all().len() > by_hand);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.slskd_remove(&r.admin).await.unwrap();
    assert!(r.music.slskd_get(&r.admin).unwrap().is_none());
    assert_eq!(state(&r, id), RequestState::Approved);
    assert_eq!(all().len(), by_hand, "ours end, those by hand go on");
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);

    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    let gone = || net.w().at("SABnzbd_nzo_1") == crate::usenet_faults::At::Gone;
    assert!(!gone());
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.usenet_remove(&r.admin).await.unwrap();
    assert!(r.music.usenet_get(&r.admin).unwrap().is_none());
    assert!(gone());
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test(start_paused = true)]
async fn slskd_removed_in_the_middle_of_a_search_orders_nothing_and_goes_at_the_second_try() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    let hold = Arc::new(tokio::sync::Notify::new());
    r.slskd.0.lock().unwrap().hold = Some(Arc::clone(&hold));
    let music = r.music.clone();
    let round = tokio::spawn(async move { music.slskd_run().await });
    while r.slskd.searches() == 0 {
        tokio::task::yield_now().await;
    }
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let e = r.music.slskd_remove(&r.admin).await.unwrap_err();
    assert!(matches!(
        e,
        engine_domain::EngineError::Conflict {
            code: "service_busy",
            ..
        }
    ));
    hold.notify_one();
    round.await.unwrap().unwrap();
    assert!(users(&r).is_empty(), "nothing is ordered after that");
    r.music.slskd_remove(&r.admin).await.unwrap();
    assert!(r.music.slskd_get(&r.admin).unwrap().is_none());
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);
    assert!(users(&r).is_empty());
}

#[tokio::test]
async fn a_service_that_was_switched_off_first_ends_its_downloads_too_when_it_is_removed() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    connect(&r);
    request(&r);
    r.slskd.answer(TWO);
    r.music.backends_run().await.unwrap();
    r.slskd.running(10);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let off = SlskdInput {
        enabled: Some(false),
        ..input(&r)
    };
    r.music.slskd_save(&r.admin, off).unwrap();
    r.music.slskd_remove(&r.admin).await.unwrap();
    assert!(r.slskd.0.lock().unwrap().transfers.is_empty());

    let mut r = rig();
    let lidarr = MockLidarr::default();
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    request(&r);
    r.music.backends_run().await.unwrap();
    assert_eq!(net.w().orders, 1);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let off = UsenetInput {
        enabled: Some(false),
        ..usenet_input(&r)
    };
    r.music.usenet_save(&r.admin, off).unwrap();
    r.music.usenet_remove(&r.admin).await.unwrap();
    assert!(net.w().at("SABnzbd_nzo_1") == crate::usenet_faults::At::Gone);
}

#[tokio::test]
async fn an_album_a_removed_sabnzbd_still_checks_is_not_loaded_again() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    net.w()
        .set("SABnzbd_nzo_1", crate::usenet_faults::At::Checking);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.usenet_remove(&r.admin).await.unwrap();
    next_round(&r).await;
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 0);
    assert!(note(&r, id).contains("downloaded already"));
}

#[tokio::test]
async fn an_album_a_removed_sabnzbd_worked_on_goes_to_the_next_service() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    assert_eq!(net.w().orders, 1);
    r.music.usenet_delete(&r.admin).unwrap();
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    next_round(&r).await;
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);
    assert_eq!(state(&r, id), RequestState::Processing);
    assert!(r.music.usenet_wanted(&r.admin).unwrap().is_empty());
    assert_eq!(net.w().orders, 1);
}

#[tokio::test]
async fn a_removed_slskd_that_comes_back_at_once_goes_on_with_its_order() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    connect(&r);
    let id = request(&r);
    r.slskd.answer(TWO);
    r.music.backends_run().await.unwrap();
    r.slskd.running(10);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.music.slskd_delete(&r.admin).unwrap();
    connect(&r);
    next_round(&r).await;
    next_round(&r).await;
    assert_eq!(stage(&r).0, "downloading");
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(users(&r).len(), 1, "one order");
    assert!(lidarr.0.lock().unwrap().added_albums.is_empty());
    assert!(r.slskd.0.lock().unwrap().cancels.is_empty());
}

#[tokio::test]
async fn an_album_a_removed_slskd_has_loaded_or_half_handed_over_is_not_loaded_again() {
    for half in [false, true] {
        let mut r = rig();
        let (net, lidarr) = (Net::default(), MockLidarr::default());
        restart_with_all(&mut r, &net, &lidarr);
        connect(&r);
        let id = loaded(&r).await;
        if half {
            mode(&r.root, 0o555);
            r.music.slskd_run().await.unwrap();
            mode(&r.root, 0o755);
            assert_eq!(stage(&r), ("downloading", "import_waits".into()));
        }
        r.music.slskd_delete(&r.admin).unwrap();
        r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
        next_round(&r).await;
        next_round(&r).await;
        assert!(lidarr.0.lock().unwrap().added_albums.is_empty());
        assert_eq!(state(&r, id), RequestState::Processing);
        assert!(note(&r, id).contains("downloaded already"));
        let dir = r.downloads.join("1997 - OK Computer");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 13);

        connect(&r);
        next_round(&r).await;
        assert_eq!(stage(&r).0, "imported", "half: {half}");
        assert_eq!(albums(&r), whole());
        assert_eq!(users(&r), ["alice"], "one order");
        assert!(lidarr.0.lock().unwrap().added_albums.is_empty());
    }
}

#[tokio::test]
async fn an_album_a_removed_sabnzbd_has_loaded_is_not_loaded_again() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    net.w().finish();
    r.music.usenet_delete(&r.admin).unwrap();
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    next_round(&r).await;
    next_round(&r).await;
    assert!(lidarr.0.lock().unwrap().added_albums.is_empty());
    assert!(note(&r, id).contains("downloaded already"));

    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    next_round(&r).await;
    assert_eq!(r.ingest.0.lock().unwrap().len(), 1, "taken over");
    assert_eq!(net.w().orders, 1);
    assert!(lidarr.0.lock().unwrap().added_albums.is_empty());
}

/// Usenet brings albums only, so there too the artist becomes one request per studio album.
#[tokio::test]
async fn with_usenet_alone_an_artist_becomes_its_studio_albums() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    r.have.2.lock().unwrap().push(KID_A.into());
    let id = artist_request(&r, ARTIST);
    for _ in 0..4 {
        r.music.backends_run().await.unwrap();
        assert_eq!(state(&r, id), RequestState::Processing);
        assert!(note(&r, id).contains("0 of 3 albums"), "{}", note(&r, id));
        let titles = ["OK Computer", "Pablo Honey", "The Bends"];
        assert_eq!(album_titles(&r), titles);
        advance(&r, MIN / 2);
    }
    assert!(
        net.w().orders >= 1,
        "the albums take the way through Usenet"
    );
    assert_eq!(r.slskd.searches(), 0);
    // Lidarr beside it brings whole artists itself.
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let id = artist_request(&r, "11111111-2222-4333-8444-555555555555");
    r.music.backends_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(lidarr.0.lock().unwrap().added_artists.len(), 1);
}

/// Lidarr was there first and refused the song. slskd, connected later, brings it.
#[tokio::test]
async fn a_song_refused_beside_lidarr_goes_on_once_slskd_is_connected() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    let song = track_request(&r, SONG);
    let declined = track_request(&r, SONG2);
    r.music.backends_run().await.unwrap();
    assert_eq!(state(&r, song), RequestState::Approved, "nobody is there");
    r.music.decline(&r.admin, declined, None).unwrap();
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    next_round(&r).await;
    assert_eq!(state(&r, song), RequestState::Failed);
    // Asked for again it is refused at once: no second line for the same person, one for the next.
    advance(&r, MIN);
    let bob = limited(&r);
    let ask = |a: &Actor| r.music.create(a, one_song(SONG)).unwrap();
    assert_eq!(ask(&r.admin).id, song);
    let again = ask(&bob).id;
    assert_ne!(again, song);
    next_round(&r).await;
    assert_eq!(state(&r, again), RequestState::Failed);

    // Switched off, slskd brings nothing.
    let off = SlskdInput {
        enabled: Some(false),
        ..input(&r)
    };
    r.music.slskd_save(&r.admin, off).unwrap();
    assert_eq!(state(&r, again), RequestState::Failed);
    connect(&r);
    assert_eq!(state(&r, again), RequestState::Approved);
    assert_eq!(note(&r, again), "");
    assert_eq!(state(&r, song), RequestState::Failed, "the song loads once");
    assert_eq!(state(&r, declined), RequestState::Declined);
    karma_answer(&r);
    next_round(&r).await;
    assert_eq!(state(&r, again), RequestState::Processing);
    assert_eq!(users(&r), ["alice"]);
}

/// Nobody can say which of the two entries is ours, so none is ended. While one of them loads, the
/// album is not ordered a second time.
#[tokio::test]
async fn an_album_whose_old_order_slskd_lists_twice_waits_until_both_have_ended() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd
        .0
        .lock()
        .unwrap()
        .orders
        .push_back(Order::AnswerLost);
    r.slskd.answer(TWO);
    r.music.slskd_run().await.unwrap();
    foreign(&r, TWO, "erin", TransferStatus::InProgress);
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let id = request(&r);
    r.slskd.answer(TWO);
    watch(&r, 10).await;
    assert_eq!(users(&r), ["erin"]);
    assert!(note(&r, id).contains("has not ended"), "{}", note(&r, id));
    // One of them is gone. The one that is left may be somebody else's: it goes on.
    let ours = |t: &Transfer| t.id.starts_with("t1-");
    r.slskd.0.lock().unwrap().transfers.retain(|t| !ours(t));
    watch(&r, 10).await;
    assert_eq!(users(&r), ["erin"]);
    assert!(r.slskd.0.lock().unwrap().cancels.is_empty());
    r.slskd.set_all(TransferStatus::Failed("Errored".into()));
    watch(&r, 1).await;
    assert_eq!(users(&r).len(), 2, "both have ended");
}

/// Nobody else is there yet, and the next service comes a day later: the old download would go on
/// alone, and the album come twice.
#[tokio::test]
async fn removing_the_only_service_ends_its_own_downloads_and_the_album_waits() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    connect(&r);
    let id = request(&r);
    r.slskd.answer(TWO);
    r.music.backends_run().await.unwrap();
    r.slskd.running(10);
    foreign(&r, TWO, "erin", TransferStatus::InProgress);
    r.music.slskd_remove(&r.admin).await.unwrap();
    let left = r.slskd.0.lock().unwrap().transfers.clone();
    assert!(!left.is_empty() && left.iter().all(|t| t.id.starts_with("hand-")));
    assert_eq!(state(&r, id), RequestState::Approved);
    next_round(&r).await;
    assert_eq!(state(&r, id), RequestState::Approved);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);

    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    net.w().complete = r.work.join("complete");
    std::fs::create_dir_all(r.work.join("complete")).unwrap();
    restart_with_all(&mut r, &net, &lidarr);
    r.music.usenet_save(&r.admin, usenet_input(&r)).unwrap();
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    assert_eq!(net.w().orders, 1);
    r.music.usenet_remove(&r.admin).await.unwrap();
    assert!(net.w().at("SABnzbd_nzo_1") == crate::usenet_faults::At::Gone);
    assert_eq!(state(&r, id), RequestState::Approved);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    next_round(&r).await;
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);
}

/// Somebody with an account, who asks without anybody's approval, for three things a week.
fn limited(r: &Rig) -> Actor {
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO user(id, name, policy, config, created_at) VALUES (?1, 'bob', ?2, '{}', 0)",
                    rusqlite::params![bob.id.as_bytes().to_vec(), policy],
                )
                .map(|_| ())
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
    let rights = MusicRights {
        perm: MusicRequestPerm::REQUEST | MusicRequestPerm::AUTO_APPROVE,
        quota_albums: Some(3),
        quota_days: 7,
        quota_inherit: false,
    };
    r.music.set_rights(&r.admin, Some(bob.id), &rights).unwrap();
    bob
}

#[tokio::test]
async fn an_artist_counts_as_one_request_whatever_it_brings() {
    let r = rig();
    connect(&r);
    let bob = limited(&r);
    // Asked for by somebody else: it stands for the artist and is not requested twice.
    request_mbid(&r, PABLO);
    let new = |kind, mbid: &str| NewMusicRequest {
        kind,
        mbid: mbid.into(),
        title: "Radiohead".into(),
        artist: None,
    };
    let artist = new(MusicRequestKind::Artist, ARTIST);
    let id = r.music.create(&bob, artist).unwrap().id;
    let bobs = || r.music.list(&bob, Default::default()).unwrap();
    r.music.slskd_run().await.unwrap();
    // The artist itself, The Bends, OK Computer and Kid A: more than his three.
    assert_eq!(bobs().len(), 4);
    let n = note(&r, id);
    assert!(n.contains("0 of 4 albums"), "{n}");
    // The way of the whole, in albums.
    let percent = || {
        let rows = r.music.list(&r.admin, Default::default()).unwrap();
        r.music.percent(&rows).get(&id).copied()
    };
    assert_eq!(percent(), Some(0));
    r.have.2.lock().unwrap().push(BENDS.into());
    r.music.slskd_run().await.unwrap();
    r.music.slskd_run().await.unwrap();
    assert_eq!(percent(), Some(25));
    // He has asked once and may ask twice more, also when one of the albums is taken away.
    let ask = |n: u8| {
        let mbid = format!("00000000-0000-4000-8000-0000000000{n:02}");
        r.music.create(&bob, new(MusicRequestKind::Album, &mbid))
    };
    ask(1).unwrap();
    let kid_a = bobs().into_iter().find(|q| q.mbid == KID_A).unwrap().id;
    r.music.delete(&r.admin, kid_a).unwrap();
    ask(2).unwrap();
    // The end of the artist changes nothing about it.
    r.have.0.store(true, Ordering::SeqCst);
    r.music.slskd_run().await.unwrap();
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::PartiallyAvailable);
    assert!(matches!(
        ask(3),
        Err(engine_domain::EngineError::Refused { .. })
    ));
}

// ---- why nothing comes, as a code for the apps ----

fn code(r: &Rig, a: &Actor, id: Id) -> Option<&'static str> {
    let q = r.music.get(a, id).unwrap();
    r.music.error_codes(&[q]).get(&id).copied()
}

#[tokio::test]
async fn an_empty_slskd_search_says_nobody_has_it_until_somebody_does() {
    let r = rig();
    connect(&r);
    let bob = limited(&r);
    let new = NewMusicRequest {
        kind: MusicRequestKind::Album,
        mbid: ALBUM.into(),
        title: "OK Computer".into(),
        artist: Some("Radiohead".into()),
    };
    let id = r.music.create(&bob, new).unwrap().id;
    assert_eq!(code(&r, &bob, id), None, "nobody has looked");
    r.slskd.answer("search_no_responses.json");
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(code(&r, &r.admin, id), Some("nobody_has_it"));
    // Somebody without the right to manage reads the code, never the detail.
    assert_eq!(code(&r, &bob, id), Some("nobody_has_it"));
    let error = r.music.get(&bob, id).unwrap().error.unwrap();
    assert!(!error.contains("Soulseek"), "{error}");
    // A search that gets no answer changes nothing about it.
    advance(&r, 31 * MIN);
    r.slskd
        .answer_err(ArrError::Network("connection refused".into()));
    r.music.slskd_run().await.unwrap();
    assert_eq!(code(&r, &bob, id), Some("nobody_has_it"));
    advance(&r, 31 * MIN);
    r.slskd.answer("search_flac_complete.json");
    assert_eq!(r.music.slskd_run().await.unwrap().grabbed, 1);
    assert_eq!(code(&r, &bob, id), None, "it loads");
    // The only one who has it did not deliver: that is not nobody.
    r.slskd.set_all(TransferStatus::Failed("TimedOut".into()));
    r.music.slskd_run().await.unwrap();
    assert_eq!(code(&r, &bob, id), None);
    // The second try that failed doubles the wait to an hour.
    advance(&r, 61 * MIN);
    r.slskd.answer("search_flac_complete.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 0));
    assert_eq!(code(&r, &bob, id), None);
}

#[tokio::test]
async fn an_unreachable_or_refusing_slskd_does_not_say_that_nobody_has_it() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd
        .answer_err(ArrError::Network("connection refused".into()));
    r.music.slskd_run().await.unwrap();
    assert_eq!(code(&r, &r.admin, id), None);
    advance(&r, 31 * MIN);
    r.slskd.answer("search_flac_complete.json");
    let refused = Order::Refused(500, "User is offline");
    r.slskd.0.lock().unwrap().orders.push_back(refused);
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 0));
    assert_eq!(code(&r, &r.admin, id), None);
}

#[tokio::test]
async fn a_song_says_that_only_whole_albums_come_until_slskd_is_connected() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let bob = limited(&r);
    let new = NewMusicRequest {
        kind: MusicRequestKind::Track,
        mbid: SONG.into(),
        title: "Karma Police".into(),
        artist: Some("Radiohead".into()),
    };
    let id = r.music.create(&bob, new).unwrap().id;
    r.music.backends_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    assert_eq!(code(&r, &bob, id), Some("no_single_songs"));
    connect(&r);
    assert_eq!(state(&r, id), RequestState::Approved);
    assert_eq!(code(&r, &bob, id), None);
}

/// Refused at once means that nobody has freed it: a slskd that comes later does not free it either.
#[tokio::test]
async fn a_song_refused_before_anybody_freed_it_waits_for_that_once_slskd_is_connected() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    let bob = limited(&r);
    let rights = MusicRights {
        perm: MusicRequestPerm::REQUEST,
        ..MusicRights::default()
    };
    r.music.set_rights(&r.admin, Some(bob.id), &rights).unwrap();
    let id = r.music.create(&bob, one_song(SONG)).unwrap().id;
    assert_eq!(state(&r, id), RequestState::Failed);
    connect(&r);
    next_round(&r).await;
    assert_eq!(state(&r, id), RequestState::Pending);
    assert_eq!(r.slskd.searches(), 0);
}

// ---- an album is there when all of it is ----

#[tokio::test]
async fn one_song_of_an_album_does_not_finish_its_request() {
    let r = flac_rig("flac");
    r.have.3.lock().unwrap().push((ALBUM, 1));
    // A lone MP3 is no album that only wants a better copy: the album may come as MP3 too.
    *r.have.1.lock().unwrap() = vec![r.root.join("Karma Police.mp3")];
    let id = request(&r);
    r.slskd.answer("search_flac_short_mp3_ok.json");
    let run = r.music.slskd_run().await.unwrap();
    assert_eq!((run.finished, run.grabbed), (0, 1));
    assert_eq!(state(&r, id), RequestState::Processing);
    r.have.3.lock().unwrap()[0].1 = 11;
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 0);
    r.have.3.lock().unwrap()[0].1 = 12;
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
}

#[tokio::test]
async fn an_artist_brings_an_album_with_one_song_and_leaves_one_that_is_nearly_whole() {
    let r = rig();
    connect(&r);
    *r.have.3.lock().unwrap() = vec![(KID_A, 1), (BENDS, 11), (PABLO, 14)];
    artist_request(&r, ARTIST);
    r.music.slskd_run().await.unwrap();
    // Another edition or a lost song: nobody asked for The Bends itself.
    assert_eq!(album_titles(&r), ["Kid A", "OK Computer"]);
}

#[tokio::test]
async fn an_album_that_was_there_and_is_not_whole_can_be_asked_for_again() {
    let mut r = rig();
    connect(&r);
    r.music = r
        .music
        .clone()
        .with_availability(Arc::clone(&r.have) as Arc<dyn MusicAvailabilityRepo>);
    r.have.3.lock().unwrap().push((ALBUM, 12));
    let first = request(&r);
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, first), RequestState::Available);
    assert_eq!(request_mbid(&r, ALBUM), first, "it is there: nothing new");
    let seen = |music: &MusicRequests| {
        let hit = MusicAlbumHit {
            mbid: ALBUM.into(),
            title: "OK Computer".into(),
            artist: None,
            artist_mbid: None,
            primary_type: None,
            secondary_types: Vec::new(),
            year: None,
            release_date: None,
            cover_url: String::new(),
        };
        let found = MusicSearchResult {
            artists: Vec::new(),
            albums: vec![hit],
        };
        let a = music.flag_search(&r.admin, found, None).albums.remove(0);
        (a.in_library, a.requested.map(|q| q.state))
    };
    assert_eq!(seen(&r.music), (true, Some("available")));
    r.have.3.lock().unwrap()[0].1 = 1;
    assert_eq!(seen(&r.music), (false, None), "an app offers it again");
    let second = request(&r);
    assert_ne!(second, first);
    r.music.slskd_run().await.unwrap();
    assert_eq!(state(&r, second), RequestState::Processing);
    // The one that ended does not stand in its way.
    r.music.wanted_cancel(&r.admin, second).await.unwrap();
    r.music.wanted_retry(&r.admin, second).unwrap();
    assert_ne!(state(&r, second), RequestState::Failed);
}

#[tokio::test]
async fn lidarr_gets_an_album_of_which_one_song_is_there() {
    let mut r = rig();
    let (net, lidarr) = (Net::default(), MockLidarr::default());
    restart_with_all(&mut r, &net, &lidarr);
    r.music.lidarr_save(&r.admin, lidarr_input()).unwrap();
    r.have.3.lock().unwrap().push((ALBUM, 1));
    let id = request(&r);
    r.music.backends_run().await.unwrap();
    assert_eq!(lidarr.0.lock().unwrap().added_albums.len(), 1);
    r.music.backends_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
    // Lidarr took an edition with fewer tracks and has all of them.
    r.have.3.lock().unwrap()[0].1 = 10;
    lidarr.0.lock().unwrap().album = Some(Some(LidarrProgress {
        id: 7,
        files: 10,
        tracks: 10,
    }));
    r.music.backends_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
}

// ---- the engine knows what it imported ----

#[tokio::test]
async fn an_import_without_musicbrainz_numbers_ends_its_request_once_the_library_has_read_it() {
    let r = rig();
    connect(&r);
    let id = request(&r);
    r.slskd.answer("search_flac_complete.json");
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "1997 - OK Computer");
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 0, "not read");
    assert_eq!(state(&r, id), RequestState::Processing);
    r.have.4.store(true, Ordering::SeqCst);
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    let (kind, mbid, files) = r.have.5.lock().unwrap().last().unwrap().clone();
    assert_eq!((kind, mbid.as_str()), (MusicRequestKind::Album, ALBUM));
    // The twelve tracks as they lie in the library, without the cover.
    assert_eq!(files.len(), 12);
    let dest = r.root.join("Swiftly Import/Radiohead - OK Computer (1997)");
    assert!(files.iter().all(|f| f.starts_with(&dest) && f.is_file()));
}

#[tokio::test]
async fn an_imported_song_without_a_number_ends_its_request_too() {
    let r = rig();
    connect(&r);
    let id = track_request(&r, SONG);
    karma_answer(&r);
    r.music.slskd_run().await.unwrap();
    r.slskd.set_all(TransferStatus::Succeeded);
    write_downloads(&r, "OK Computer");
    assert_eq!(r.music.slskd_run().await.unwrap().imported, 1);
    r.have.4.store(true, Ordering::SeqCst);
    assert_eq!(r.music.slskd_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    let (kind, mbid, files) = r.have.5.lock().unwrap().last().unwrap().clone();
    assert_eq!((kind, mbid.as_str()), (MusicRequestKind::Track, SONG));
    assert!(files.len() == 1 && files[0].is_file(), "{files:?}");
}
