//! Radarr and Sonarr clients against recorded JSON answers (no network), plus the real transport
//! against a local socket: redirects are refused, oversized answers are cut.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_domain::Id;
use engine_domain::requests::{ArrKind, ArrService};
use engine_requests::arr::{AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, HttpConnector};
use engine_requests::{RadarrClient, SonarrClient};
use serde_json::Value;
use swiftly_net::{Method, MockTransport, Url};

fn fx(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn base() -> Url {
    Url::parse("http://192.168.1.5:7878/radarr").unwrap()
}

fn body_of(r: &swiftly_net::Recorded) -> Value {
    serde_json::from_slice(r.body.as_deref().unwrap()).unwrap()
}

fn movie() -> AddMovie {
    AddMovie {
        tmdb_id: 603,
        title: "The Matrix".into(),
        year: Some(1999),
        profile_id: 4,
        root_folder: "/movies".into(),
        tags: vec![3],
        minimum_availability: "released".into(),
        user_tag: None,
    }
}

fn series(seasons: Vec<u32>) -> AddSeries {
    AddSeries {
        tvdb_id: 371980,
        title: "Severance".into(),
        profile_id: 4,
        root_folder: "/tv".into(),
        tags: vec![],
        series_type: "anime".into(),
        seasons,
        language_profile_id: None,
        season_folder: true,
        monitor_new_seasons: true,
        user_tag: None,
    }
}

// REQ-08
#[tokio::test]
async fn radarr_reads_profiles_folders_tags_status() {
    let t = MockTransport::new()
        .route(
            "/qualityprofile",
            200,
            &std::fs::read_to_string(fx("radarr_profiles.json")).unwrap(),
        )
        .route(
            "/rootfolder",
            200,
            &std::fs::read_to_string(fx("radarr_rootfolders.json")).unwrap(),
        )
        .route(
            "/tag",
            200,
            &std::fs::read_to_string(fx("radarr_tags.json")).unwrap(),
        )
        .route(
            "/system/status",
            200,
            &std::fs::read_to_string(fx("radarr_status.json")).unwrap(),
        );
    let c = RadarrClient::new(t, base(), "secretkey1234");
    let p = c.profiles().await.unwrap();
    assert_eq!(p.len(), 2);
    assert_eq!((p[1].id, p[1].name.as_str()), (4, "HD-1080p"));
    assert_eq!(c.root_folders().await.unwrap()[0].path, "/movies");
    assert_eq!(c.tags().await.unwrap()[1].name, "4k");
    let st = c.status().await.unwrap();
    assert_eq!(
        (st.app.as_str(), st.version.as_str()),
        ("Radarr", "5.14.0.9383")
    );
}

// REQ-07
#[tokio::test]
async fn queue_progress_is_summed_per_title() {
    let t = MockTransport::new().route(
        "/queue",
        200,
        &std::fs::read_to_string(fx("radarr_queue.json")).unwrap(),
    );
    let c = RadarrClient::new(t, base(), "k");
    let q = c.queue().await.unwrap();
    assert_eq!(q.len(), 2);
    assert_eq!(
        (q[0].arr_id, q[0].tmdb_id, q[0].progress),
        (42, Some(603), 50)
    );
    assert_eq!((q[1].arr_id, q[1].progress), (43, 0));
    let t = MockTransport::new().route("/queue", 200, r#"{"records":[]}"#);
    assert!(
        RadarrClient::new(t, base(), "k")
            .queue()
            .await
            .unwrap()
            .is_empty()
    );
    let t = MockTransport::new().route(
        "/queue",
        200,
        &std::fs::read_to_string(fx("sonarr_queue.json")).unwrap(),
    );
    let q = SonarrClient::new(t, base(), "k").queue().await.unwrap();
    assert_eq!(
        (q[0].arr_id, q[0].tvdb_id, q[0].progress),
        (9, Some(371980), 75)
    );
}

// WISH: size, time left, ETA, status word and release come from the queue entries.
#[tokio::test]
async fn queue_carries_bytes_time_left_eta_and_status() {
    use engine_requests::arr::Tracked;
    let t = MockTransport::new().route(
        "/queue",
        200,
        r#"{"records":[
{"movieId":7,"size":1000.0,"sizeleft":400.0,"status":"downloading","title":"A.Film.2001","downloadId":"HASH1",
 "timeleft":"00:02:05","estimatedCompletionTime":"2026-12-21T10:00:05Z","trackedDownloadStatus":"ok","movie":{"tmdbId":1}},
{"movieId":7,"size":1000.0,"sizeleft":1000.0,"status":"queued","title":"A.Film.2001.part2",
 "timeleft":"1.01:00:00","estimatedCompletionTime":"2026-12-22T11:00:00Z","movie":{"tmdbId":1}},
{"movieId":8,"size":500.0,"sizeleft":500.0,"status":"warning","trackedDownloadStatus":"warning",
 "errorMessage":"The download is stalled with no connections","movie":{"tmdbId":2}}]}"#,
    );
    let q = RadarrClient::new(t, base(), "k").queue().await.unwrap();
    assert_eq!((q[0].size, q[0].size_left, q[0].progress), (2000, 1400, 30));
    assert_eq!(
        q[0].time_left.as_deref(),
        Some("1.01:00:00"),
        "the longest wait"
    );
    assert_eq!(
        q[0].eta.as_deref(),
        Some("2026-12-22T11:00:00Z"),
        "the latest"
    );
    assert_eq!(q[0].status, "downloading");
    assert_eq!(q[0].release.as_deref(), Some("A.Film.2001"));
    assert_eq!(q[0].download_id.as_deref(), Some("HASH1"));
    assert_eq!(
        (q[1].status.as_str(), q[1].tracked, q[1].time_left.clone()),
        ("warning", Tracked::Warning, None)
    );
}

// WISH: the queue is read after the service was told to look at its download client, as Seerr
// does; without it the percent only moves on the service's own minute timer.
#[tokio::test]
async fn the_queue_read_first_asks_the_service_to_refresh_its_downloads() {
    let t = MockTransport::new()
        .route("/queue", 200, r#"{"records":[]}"#)
        .route_method(Method::Post, "/command", 201, r#"{"id":1}"#);
    let c = RadarrClient::new(t, base(), "k");
    c.queue().await.unwrap();
    let seen = c.mock_requests();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(
        seen[0].url.path().ends_with("/command"),
        "{:?}",
        seen[0].url
    );
    assert_eq!(
        body_of(&seen[0]),
        serde_json::json!({"name": "RefreshMonitoredDownloads"})
    );
    assert!(seen[1].url.path().ends_with("/queue"));
    // A service that refuses the command still answers the queue.
    let t = MockTransport::new().route("/queue", 200, r#"{"records":[]}"#);
    let c = SonarrClient::new(t, base(), "k");
    assert!(c.queue().await.unwrap().is_empty());
}

// The service answers the command before it has run: a queue read at once shows the percent of its last look.
#[tokio::test]
async fn the_queue_is_read_only_when_the_refresh_is_done() {
    let command = |status: &str| {
        serde_json::json!({"id": 7, "name": "RefreshMonitoredDownloads", "status": status})
            .to_string()
    };
    let t = MockTransport::new()
        .route_method(Method::Post, "/command", 201, &command("queued"))
        .route_method(Method::Get, "/command/7", 200, &command("started"))
        .route_method(Method::Get, "/command/7", 200, &command("completed"))
        .route("/queue", 200, r#"{"records":[]}"#);
    let c = RadarrClient::new(t, base(), "k");
    c.queue().await.unwrap();
    let paths: Vec<String> = c
        .mock_requests()
        .iter()
        .map(|r| r.url.path().rsplit("/v3").next().unwrap().to_owned())
        .collect();
    assert_eq!(paths, ["/command", "/command/7", "/command/7", "/queue"]);
    // A refresh that ended badly, or a service that no longer knows the command, does not hold up the queue.
    for (code, answer) in [(200, command("failed")), (404, String::from("{}"))] {
        let t = MockTransport::new()
            .route_method(Method::Post, "/command", 201, &command("queued"))
            .route_method(Method::Get, "/command/7", code, &answer)
            .route("/queue", 200, r#"{"records":[]}"#);
        let c = SonarrClient::new(t, base(), "k");
        assert!(c.queue().await.unwrap().is_empty());
    }
}

// REQ-02
#[tokio::test]
async fn radarr_adds_a_new_movie_with_the_chosen_settings() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/movie", 200, "[]")
        .route_method(
            Method::Post,
            "/movie",
            201,
            &std::fs::read_to_string(fx("radarr_movie_added.json")).unwrap(),
        );
    let c = RadarrClient::new(t, base(), "secretkey1234");
    assert_eq!(c.add_movie(&movie()).await.unwrap(), 77);
    let reqs = c.mock_requests();
    let post = reqs.iter().find(|r| r.method == Method::Post).unwrap();
    assert!(
        post.url.path().ends_with("/radarr/api/v3/movie"),
        "{}",
        post.url
    );
    assert_eq!(post.header("x-api-key"), Some("secretkey1234"));
    let b = body_of(post);
    assert_eq!(b["tmdbId"], 603);
    assert_eq!(b["qualityProfileId"], 4);
    assert_eq!(b["rootFolderPath"], "/movies");
    assert_eq!(b["tags"], serde_json::json!([3]));
    assert_eq!(b["minimumAvailability"], "released");
    assert_eq!(b["addOptions"]["searchForMovie"], true);
}

// REQ-03
#[tokio::test]
async fn radarr_movie_with_a_file_is_not_added_again() {
    let t = MockTransport::new().route_method(
        Method::Get,
        "/movie",
        200,
        &std::fs::read_to_string(fx("radarr_movie_hasfile.json")).unwrap(),
    );
    let c = RadarrClient::new(t, base(), "k");
    assert_eq!(c.add_movie(&movie()).await.unwrap(), 42);
    assert!(c.mock_requests().iter().all(|r| r.method == Method::Get));
}

// REQ-04
#[tokio::test]
async fn radarr_unmonitored_movie_is_monitored_and_searched() {
    let t = MockTransport::new()
        .route_method(
            Method::Get,
            "/movie",
            200,
            &std::fs::read_to_string(fx("radarr_movie_unmonitored.json")).unwrap(),
        )
        .route_method(Method::Put, "/movie/42", 202, "{}")
        .route_method(Method::Post, "/command", 201, "{}");
    let c = RadarrClient::new(t, base(), "k");
    assert_eq!(c.add_movie(&movie()).await.unwrap(), 42);
    let reqs = c.mock_requests();
    let put = reqs.iter().find(|r| r.method == Method::Put).unwrap();
    let b = body_of(put);
    assert_eq!(b["monitored"], true);
    assert_eq!(b["rootFolderPath"], "/movies");
    assert_eq!(b["tags"], serde_json::json!([2, 3]));
    let cmd = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/command"))
        .unwrap();
    assert_eq!(body_of(cmd)["name"], "MoviesSearch");
}

// Somebody else was faster between the look and the add: the title is there, so it counts as added.
#[tokio::test(start_paused = true)]
async fn a_title_the_service_has_meanwhile_counts_as_added() {
    for (code, text) in [
        (
            400,
            r#"[{"errorMessage":"This movie has already been added"}]"#,
        ),
        (
            409,
            r#"{"message":"UNIQUE constraint failed: MovieMetadata.TmdbId"}"#,
        ),
    ] {
        let t = MockTransport::new()
            .route_method(Method::Get, "/movie", 200, "[]")
            .route_method(
                Method::Get,
                "/movie",
                200,
                r#"[{"id":42,"monitored":true}]"#,
            )
            .route_method(Method::Post, "/movie", code, text)
            .route_method(Method::Post, "/command", 201, "{}");
        let c = RadarrClient::new(t, base(), "k");
        assert_eq!(c.add_movie(&movie()).await.unwrap(), 42);
        let t = MockTransport::new()
            .route_method(Method::Get, "/series", 200, "[]")
            .route_method(
                Method::Get,
                "/series",
                200,
                r#"[{"id":9,"seasons":[{"seasonNumber":2,"monitored":false}]}]"#,
            )
            .route_method(
                Method::Get,
                "/series",
                200,
                r#"[{"id":9,"seasons":[{"seasonNumber":2,"monitored":true}]}]"#,
            )
            .route_method(Method::Get, "/series/lookup", 200, "[]")
            .route_method(Method::Get, "/episode", 200, "[]")
            .route_method(Method::Post, "/series", code, text)
            .route_method(Method::Put, "/series/9", 202, "{}")
            .route_method(Method::Post, "/command", 201, "{}");
        let c = SonarrClient::new(t, base(), "k");
        assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
        let put = c
            .mock_requests()
            .into_iter()
            .find(|r| r.method == Method::Put)
            .unwrap();
        assert_eq!(body_of(&put)["seasons"][0]["monitored"], true);
    }
}

// A real refusal stays one, with the words of the service.
#[tokio::test(start_paused = true)]
async fn a_refused_title_the_service_does_not_have_stays_refused() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/movie", 200, "[]")
        .route_method(
            Method::Post,
            "/movie",
            400,
            r#"[{"errorMessage":"Path is already configured for an existing movie"}]"#,
        );
    let c = RadarrClient::new(t, base(), "k");
    assert_eq!(
        c.add_movie(&movie()).await.unwrap_err(),
        ArrError::Http(
            400,
            "Path is already configured for an existing movie".into()
        )
    );
}

// REQ-05
#[tokio::test]
async fn sonarr_new_series_monitors_only_the_requested_seasons() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/series", 200, "[]")
        .route_method(
            Method::Get,
            "/series/lookup",
            200,
            &std::fs::read_to_string(fx("sonarr_lookup.json")).unwrap(),
        )
        .route_method(
            Method::Post,
            "/series",
            201,
            &std::fs::read_to_string(fx("sonarr_series_added.json")).unwrap(),
        );
    let c = SonarrClient::new(t, base(), "k");
    assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
    let reqs = c.mock_requests();
    let post = reqs.iter().find(|r| r.method == Method::Post).unwrap();
    let b = body_of(post);
    assert_eq!(b["tvdbId"], 371980);
    assert_eq!(b["seriesType"], "anime");
    let monitored: Vec<(u64, bool)> = b["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["seasonNumber"].as_u64().unwrap(),
                s["monitored"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        monitored,
        vec![(0, false), (1, false), (2, true), (3, false)]
    );
    assert_eq!(b["addOptions"]["ignoreEpisodesWithFiles"], true);
}

#[tokio::test]
async fn sonarr_new_series_carries_tags_language_profile_and_the_monitor_flags() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/series", 200, "[]")
        .route_method(
            Method::Get,
            "/series/lookup",
            200,
            &std::fs::read_to_string(fx("sonarr_lookup.json")).unwrap(),
        )
        .route_method(
            Method::Post,
            "/series",
            201,
            &std::fs::read_to_string(fx("sonarr_series_added.json")).unwrap(),
        );
    let c = SonarrClient::new(t, base(), "k");
    let mut add = series(vec![1]);
    add.tags = vec![3, 8];
    add.language_profile_id = Some(5);
    add.season_folder = false;
    add.monitor_new_seasons = false;
    c.add_series(&add).await.unwrap();
    let reqs = c.mock_requests();
    let b = body_of(reqs.iter().find(|r| r.method == Method::Post).unwrap());
    assert_eq!(b["tags"], serde_json::json!([3, 8]));
    assert_eq!(b["languageProfileId"], 5);
    assert_eq!(b["seasonFolder"], false);
    assert_eq!(b["monitorNewItems"], "none");
    assert_eq!(b["seriesType"], "anime");
    assert_eq!(b["qualityProfileId"], 4);
    assert_eq!(b["rootFolderPath"], "/tv");
}

#[tokio::test]
async fn sonarr_language_profiles_are_listed_and_missing_on_v4() {
    let t = MockTransport::new().route(
        "/languageprofile",
        200,
        r#"[{"id":1,"name":"English"},{"id":2,"name":"Deutsch"}]"#,
    );
    let l = SonarrClient::new(t, base(), "k")
        .language_profiles()
        .await
        .unwrap();
    assert_eq!((l[1].id, l[1].name.as_str()), (2, "Deutsch"));
    // Sonarr 4.0.20 keeps the route and answers one stub entry named Deprecated: not a choice.
    let t = MockTransport::new().route(
        "/languageprofile",
        200,
        r#"[{"id":1,"name":"Deprecated","languages":[]}]"#,
    );
    assert!(
        SonarrClient::new(t, base(), "k")
            .language_profiles()
            .await
            .unwrap()
            .is_empty()
    );
    // Older Sonarr v4 builds have no such route.
    let t = MockTransport::new().route("/languageprofile", 404, "{}");
    assert!(
        SonarrClient::new(t, base(), "k")
            .language_profiles()
            .await
            .unwrap()
            .is_empty()
    );
}

// REQ-06
#[tokio::test]
async fn sonarr_existing_series_keeps_other_seasons_and_monitors_new_episodes() {
    let before = std::fs::read_to_string(fx("sonarr_series_existing.json")).unwrap();
    let episodes = std::fs::read_to_string(fx("sonarr_episodes.json")).unwrap();
    let t = MockTransport::new()
        .route_method(Method::Get, "/series", 200, &before)
        .route_method(
            Method::Get,
            "/series",
            200,
            &before.replace("false", "true"),
        )
        .route_method(Method::Put, "/series/9", 202, "{}")
        .route_method(Method::Get, "/episode", 200, &episodes)
        .route_method(
            Method::Get,
            "/episode",
            200,
            &episodes.replace("false", "true"),
        )
        .route_method(Method::Put, "/episode/monitor", 202, "{}")
        .route_method(Method::Post, "/command", 201, "{}");
    let c = SonarrClient::new(t, base(), "k");
    assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
    let reqs = c.mock_requests();
    let put = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/series/9"))
        .unwrap();
    let b = body_of(put);
    assert_eq!(
        b["seasons"][0]["monitored"], true,
        "season 1 keeps its flag"
    );
    assert_eq!(
        b["seasons"][1]["monitored"], true,
        "season 2 is now monitored"
    );
    let mon = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/episode/monitor"))
        .unwrap();
    assert_eq!(body_of(mon)["episodeIds"], serde_json::json!([201, 202]));
    let cmd = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/command"))
        .unwrap();
    assert_eq!(body_of(cmd)["name"], "SeasonSearch");
}

/// Sonarr writes the seasons of a new show once more after the add; a change before that is lost.
#[tokio::test(start_paused = true)]
async fn a_second_season_waits_until_sonarr_is_done_adding_the_show() {
    let busy = r#"[{"id":9,"addOptions":{"monitor":"unknown"},"seasons":[{"seasonNumber":2,"monitored":false}]}]"#;
    let done = r#"[{"id":9,"seasons":[{"seasonNumber":1,"monitored":true},{"seasonNumber":2,"monitored":false}]}]"#;
    let taken = done.replace("false", "true");
    let client = |answers: &[&str]| {
        let mut t = MockTransport::new();
        for a in answers {
            t = t.route_method(Method::Get, "/series", 200, a);
        }
        let t = t
            .route_method(Method::Put, "/series/9", 202, "{}")
            .route_method(Method::Get, "/episode", 200, "[]")
            .route_method(Method::Post, "/command", 201, "{}");
        SonarrClient::new(t, base(), "k")
    };
    let c = client(&[busy, busy, done, &taken]);
    assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
    let reqs = c.mock_requests();
    let at = reqs.iter().position(|r| r.method == Method::Put).unwrap();
    assert_eq!(
        at,
        reqs.iter().take_while(|r| r.method == Method::Get).count()
    );
    assert_eq!(body_of(&reqs[at])["seasons"].as_array().unwrap().len(), 2);

    // Lost all the same: set once more.
    let c = client(&[done, done, done, &taken]);
    assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
    let puts = |c: &SonarrClient<MockTransport>| {
        let r = c.mock_requests();
        r.iter().filter(|r| r.method == Method::Put).count()
    };
    assert_eq!(puts(&c), 2);

    // The season is watched but one episode is not: set as well. One with a file may stay as it is.
    let episode = |on: bool| {
        format!(
            r#"[{{"id":1,"seasonNumber":2,"monitored":{on}}},{{"id":2,"seasonNumber":2,"monitored":false,"hasFile":true}},{{"id":3,"seasonNumber":1,"monitored":false}}]"#
        )
    };
    let mut t = MockTransport::new().route_method(Method::Get, "/series", 200, &taken);
    for on in [true, false, false, true] {
        t = t.route_method(Method::Get, "/episode", 200, &episode(on));
    }
    let t = t
        .route_method(Method::Put, "/series/9", 202, "{}")
        .route_method(Method::Put, "/episode/monitor", 202, "{}")
        .route_method(Method::Post, "/command", 201, "{}");
    let c = SonarrClient::new(t, base(), "k");
    assert_eq!(c.add_series(&series(vec![2])).await.unwrap(), 9);
    assert_eq!(puts(&c), 4, "show and episodes, twice");

    // Never watched, or never done: said so instead of counted as sent, and it ends.
    let c = client(&[done]);
    let e = c.add_series(&series(vec![2])).await.unwrap_err();
    assert!(
        matches!(&e, ArrError::Unfinished(m) if m.contains("Staffel 2")),
        "{e}"
    );
    let c = client(&[busy]);
    let e = c.add_series(&series(vec![2])).await.unwrap_err();
    assert!(matches!(e, ArrError::Unfinished(_)), "{e}");
    assert_eq!(puts(&c), 0);
}

#[tokio::test]
async fn errors_are_mapped_and_never_carry_the_key() {
    for (status, want) in [
        (401, ArrError::Unauthorized),
        (404, ArrError::NotFound),
        (302, ArrError::Redirected),
    ] {
        let t = MockTransport::new().route("/qualityprofile", status, "");
        let e = RadarrClient::new(t, base(), "topsecretkey")
            .profiles()
            .await
            .unwrap_err();
        assert_eq!(e, want);
    }
    let t = MockTransport::new().route(
        "/qualityprofile",
        400,
        r#"[{"errorMessage":"Path is invalid"}]"#,
    );
    let e = RadarrClient::new(t, base(), "topsecretkey")
        .profiles()
        .await
        .unwrap_err();
    assert_eq!(e, ArrError::Http(400, "Path is invalid".into()));
    assert!(!e.to_string().contains("topsecretkey"));
}

trait Seen {
    fn mock_requests(&self) -> Vec<swiftly_net::Recorded>;
}
impl Seen for RadarrClient<MockTransport> {
    fn mock_requests(&self) -> Vec<swiftly_net::Recorded> {
        self.transport().requests()
    }
}
impl Seen for SonarrClient<MockTransport> {
    fn mock_requests(&self) -> Vec<swiftly_net::Recorded> {
        self.transport().requests()
    }
}

fn svc(url: &str) -> ArrService {
    ArrService {
        id: Id::from_bytes([1; 16]),
        kind: ArrKind::Radarr,
        name: "r".into(),
        url: url.into(),
        api_key_enc: None,
        profile_id: None,
        root_folder: None,
        is_4k: false,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    }
}

async fn serve_once(reply: Vec<u8>) -> (u16, tokio::task::JoinHandle<usize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let h = tokio::spawn(async move {
        let mut hits = 0;
        // Accept until the test is done: a followed redirect would show up as a second hit.
        while let Ok(Ok((mut s, _))) =
            tokio::time::timeout(std::time::Duration::from_millis(600), l.accept()).await
        {
            hits += 1;
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(&reply).await;
            let _ = s.shutdown().await;
        }
        hits
    });
    (port, h)
}

// REQ-09
#[tokio::test]
async fn a_redirect_from_the_service_is_refused_and_not_followed() {
    let (port, hits) = serve_once(
        b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/elsewhere\r\nContent-Length: 0\r\n\r\n".to_vec(),
    )
    .await;
    let api = HttpConnector
        .connect(&svc(&format!("http://127.0.0.1:{port}")), "k")
        .unwrap();
    assert_eq!(api.profiles().await.unwrap_err(), ArrError::Redirected);
    assert_eq!(hits.await.unwrap(), 1);
}

// REQ-10
#[tokio::test]
async fn an_oversized_answer_is_cut() {
    let mut reply =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 6291456\r\n\r\n"
            .to_vec();
    reply.extend(std::iter::repeat_n(b' ', 1024));
    let (port, _h) = serve_once(reply).await;
    let api = HttpConnector
        .connect(&svc(&format!("http://127.0.0.1:{port}")), "k")
        .unwrap();
    assert!(
        matches!(api.profiles().await.unwrap_err(), ArrError::Network(m) if m.contains("too large"))
    );
}

#[tokio::test]
async fn a_bad_address_is_refused_before_any_request() {
    for url in ["http://169.254.169.254/", "ftp://x", "http://u:p@h"] {
        assert!(HttpConnector.connect(&svc(url), "k").is_err(), "{url}");
    }
}

/// The settings page shows these sentences: German, and never transport details or the key.
#[test]
fn errors_read_as_plain_german_for_the_admin() {
    let net = ArrError::Network("Transport(Other(\"dns error: KEY123\"))".into());
    assert_eq!(
        net.user_text(),
        "Keine Verbindung. Stimmt die Adresse und läuft der Dienst?"
    );
    for e in [
        net,
        ArrError::Unauthorized,
        ArrError::NotFound,
        ArrError::Redirected,
        ArrError::Http(500, "boom KEY123".into()),
        ArrError::Parse,
        ArrError::Unsupported,
    ] {
        let t = e.user_text();
        assert!(!t.contains("KEY123") && !t.contains("Transport"), "{t}");
        assert!(t.ends_with('.') || t.ends_with('?'), "{t}");
    }
}

// REQ-DEL-4: what the services say about the files of a title is handed on word for word; what is missing stays unknown.
#[tokio::test]
async fn what_radarr_and_sonarr_say_about_files_is_read_as_it_is() {
    use engine_requests::arr::{EpisodeRow, FileRow, HistoryRow, Holding};
    let radarr = |entry: (u16, &str), files: &str, history: &str| {
        let t = MockTransport::new()
            .route_method(Method::Get, "/movie/42", entry.0, entry.1)
            .route_method(Method::Get, "/moviefile", 200, files)
            .route_method(Method::Get, "/history/movie", 200, history);
        RadarrClient::new(t, base(), "k")
    };
    let c = radarr(
        (
            200,
            r#"{"id":42,"tmdbId":603,"added":"2026-01-01T00:00:00Z","path":"/m/F","hasFile":true,"monitored":true}"#,
        ),
        r#"[{"id":7,"movieId":42,"path":"/m/F/f.mkv","size":9,"dateAdded":"1970-01-01T00:01:00Z"},{}]"#,
        r#"[{"id":3,"movieId":42,"eventType":"downloadFolderImported","downloadId":"A","date":"1970-01-01T00:01:00Z","data":{"importedPath":"/m/F/f.mkv","fileId":"7","size":"9"}},{}]"#,
    );
    let file = FileRow {
        id: Some(7),
        owner: Some(42),
        season: None,
        path: Some("/m/F/f.mkv".into()),
        size: Some(9),
        added: Some(60),
    };
    let import = HistoryRow {
        id: Some(3),
        owner: Some(42),
        kind: Some("downloadFolderImported".into()),
        download: Some("A".into()),
        path: Some("/m/F/f.mkv".into()),
        size: Some(9),
        file: Some(7),
        at: Some(60),
    };
    let want = Holding {
        number: Some(42),
        title: Some(603),
        added: Some("2026-01-01T00:00:00Z".into()),
        folder: Some("/m/F".into()),
        filled: Some(1),
        watched: Some(true),
        seasons: vec![],
        files: Some(vec![file, FileRow::default()]),
        episodes: None,
        history: Some(vec![import, HistoryRow::default()]),
    };
    assert_eq!(c.holding(42, 603).await.unwrap(), want);
    // An answer of another shape is no empty list.
    let odd = radarr((200, "{}"), "{}", r#"{"records":[]}"#);
    assert_eq!(odd.holding(42, 603).await.unwrap(), Holding::default());

    let s = SonarrClient::new(
        MockTransport::new()
            .route_method(Method::Get, "/episodefile", 200, r#"[{"id":7,"seriesId":9,"seasonNumber":1}]"#)
            .route_method(Method::Get, "/episode", 200, r#"[{"id":101,"seriesId":9,"seasonNumber":1,"episodeNumber":2,"hasFile":true,"episodeFileId":7,"monitored":false}]"#)
            .route_method(Method::Get, "/history/series", 200, "[]")
            .route_method(Method::Get, "/series/9", 200, r#"{"id":9,"tvdbId":371980,"seasons":[{"seasonNumber":1,"monitored":true},{}],"statistics":{"episodeFileCount":0}}"#),
        base(),
        "k",
    );
    let h = s.holding(9, 371_980).await.unwrap();
    assert_eq!((h.filled, h.files.unwrap()[0].season), (Some(0), Some(1)));
    assert_eq!(h.seasons, [(Some(1), Some(true)), (None, None)]);
    let episode = EpisodeRow {
        id: Some(101),
        owner: Some(9),
        season: Some(1),
        number: Some(2),
        has_file: Some(true),
        file: Some(7),
        watched: Some(false),
        absolute: None,
    };
    assert_eq!(h.episodes, Some(vec![episode]));
}

/// What Sonarr reads in a path; an answer to something else is no "nothing".
#[tokio::test]
async fn sonarr_says_how_it_reads_a_path() {
    let ask = async |status: u16, body: &'static str| {
        let http = MockTransport::new().route_method(Method::Get, "/parse", status, body);
        let s = SonarrClient::new(http, base(), "k");
        s.reads("/tv/Show/Season 02/German.srt", "x").await
    };
    let counted = r#"{"title":"x","parsedEpisodeInfo":{"seasonNumber":0,"episodeNumbers":[],"absoluteEpisodeNumbers":[2],"fullSeason":false}}"#;
    let r = ask(200, counted).await.unwrap();
    assert_eq!(
        (r.season, r.absolute, r.full_season),
        (Some(0), vec![2], false)
    );
    assert!(!r.nothing && r.special, "it does not say that it is none");
    let no_special = r#"{"title":"x","parsedEpisodeInfo":{"seasonNumber":2,"episodeNumbers":[1],"absoluteEpisodeNumbers":[],"fullSeason":false,"special":false,"isPossibleSpecialEpisode":false}}"#;
    assert!(!ask(200, no_special).await.unwrap().special);
    // All of what 4.0.20 answers when it reads nothing.
    let nothing = r#"{"title":"x","customFormatScore":0}"#;
    assert!(ask(200, nothing).await.unwrap().nothing);
    let special = r#"{"title":"x","parsedEpisodeInfo":{"seasonNumber":1,"episodeNumbers":[1],"absoluteEpisodeNumbers":[],"fullSeason":false,"special":true}}"#;
    assert!(ask(200, special).await.unwrap().special);
    for (status, body) in [
        (200, "{}"),
        (200, "[]"),
        (200, r#"{"title":"x"}"#),
        (200, r#"{"title":"y","customFormatScore":0}"#),
        (200, r#"{"customFormatScore":0}"#),
        (
            200,
            r#"{"title":"x","customFormatScore":0,"parsedEpisodeInfo":null}"#,
        ),
        (
            200,
            r#"{"title":"x","parsedEpisodeInfo":{"seasonNumber":1}}"#,
        ),
        (404, "{}"),
        (500, "{}"),
    ] {
        assert!(ask(status, body).await.is_err(), "{status} {body}");
    }
}

// REQ-DEL-5: what another service has of a title; doubt is an error, not "nothing".
#[tokio::test]
async fn the_files_of_a_title_are_found_under_whatever_number() {
    let ask = async |all: &str, files: (u16, &str)| {
        let t = MockTransport::new()
            .route_method(Method::Get, "/moviefile", files.0, files.1)
            .route_method(Method::Get, "/movie", 200, all);
        RadarrClient::new(t, base(), "k").title_files(603).await
    };
    let one = r#"[{"id":8,"tmdbId":603},{"id":9,"tmdbId":604}]"#;
    let l = ask(one, (200, r#"[{"id":7,"movieId":8}]"#)).await.unwrap();
    assert_eq!((l.len(), l[0].id), (1, Some(7)));
    assert!(ask("[]", (200, "[]")).await.unwrap().is_empty());
    assert!(ask("{}", (200, "[]")).await.is_err());
    assert!(ask(r#"[{"id":8}]"#, (200, "[]")).await.is_err());
    assert!(ask(one, (200, "{}")).await.is_err());
    assert!(ask(one, (500, "[]")).await.is_err());
}

// WP-2: shapes of Radarr 7 / Sonarr 4 queue entries that went wrong
#[tokio::test]
async fn a_failed_or_blocked_download_is_rated_with_its_message() {
    use engine_requests::arr::Tracked;
    let t = MockTransport::new().route(
        "/queue",
        200,
        &std::fs::read_to_string(fx("radarr_queue_failed.json")).unwrap(),
    );
    let q = RadarrClient::new(t, base(), "k").queue().await.unwrap();
    let by = |id: i64| q.iter().find(|i| i.arr_id == id).unwrap();
    assert_eq!(by(50).tracked, Tracked::Error);
    assert_eq!(
        by(50).message.as_deref(),
        Some("The download is missing files")
    );
    assert_eq!(
        by(51).tracked,
        Tracked::Warning,
        "an import block is not final"
    );
    assert!(
        by(51)
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("Found matching movie")),
        "the first message only"
    );
    assert_eq!(
        (by(52).tracked, by(52).message.clone()),
        (Tracked::Ok, None)
    );
    assert_eq!(
        (by(53).tracked, by(53).message.as_deref()),
        (
            Tracked::Warning,
            Some("The download is stalled with no connections")
        ),
        "no statusMessages: errorMessage is used"
    );
    // The progress of the old fixtures is unchanged.
    assert_eq!(by(52).progress, 50);

    let t = MockTransport::new().route(
        "/queue",
        200,
        &std::fs::read_to_string(fx("sonarr_queue_warning.json")).unwrap(),
    );
    let q = SonarrClient::new(t, base(), "k").queue().await.unwrap();
    assert_eq!(q.len(), 1, "one entry per series");
    assert_eq!(q[0].tracked, Tracked::Warning, "the worst episode counts");
    assert!(
        q[0].message
            .as_deref()
            .is_some_and(|m| m.starts_with("No files found"))
    );
    assert_eq!(q[0].progress, 25);
}

#[tokio::test]
async fn not_stuck_reads_radarr_hasfile_and_sonarr_statistics() {
    let t = MockTransport::new().route_method(
        Method::Get,
        "/movie/42",
        200,
        r#"{"id":42,"hasFile":true}"#,
    );
    assert!(
        RadarrClient::new(t, base(), "k")
            .not_stuck(42, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/movie/42",
        200,
        r#"{"id":42,"hasFile":false}"#,
    );
    assert!(
        !RadarrClient::new(t, base(), "k")
            .not_stuck(42, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(Method::Get, "/movie/42", 404, "{}");
    assert!(
        !RadarrClient::new(t, base(), "k")
            .not_stuck(42, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/series/9",
        200,
        r#"{"id":9,"statistics":{"episodeFileCount":3,"episodeCount":10}}"#,
    );
    assert!(
        SonarrClient::new(t, base(), "k")
            .not_stuck(9, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/series/9",
        200,
        r#"{"id":9,"statistics":{"episodeFileCount":0}}"#,
    );
    assert!(
        !SonarrClient::new(t, base(), "k")
            .not_stuck(9, &[])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn not_stuck_while_the_title_is_not_out_yet() {
    let t = MockTransport::new().route_method(
        Method::Get,
        "/movie/42",
        200,
        r#"{"id":42,"hasFile":false,"isAvailable":false}"#,
    );
    assert!(
        RadarrClient::new(t, base(), "k")
            .not_stuck(42, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/movie/42",
        200,
        r#"{"id":42,"hasFile":false,"isAvailable":true}"#,
    );
    assert!(
        !RadarrClient::new(t, base(), "k")
            .not_stuck(42, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/series/9",
        200,
        r#"{"id":9,"statistics":{"episodeFileCount":0,"episodeCount":0}}"#,
    );
    assert!(
        SonarrClient::new(t, base(), "k")
            .not_stuck(9, &[])
            .await
            .unwrap()
    );
    let t = MockTransport::new().route_method(
        Method::Get,
        "/series/9",
        200,
        r#"{"id":9,"statistics":{"episodeFileCount":0,"episodeCount":4}}"#,
    );
    assert!(
        !SonarrClient::new(t, base(), "k")
            .not_stuck(9, &[])
            .await
            .unwrap()
    );
}

// Every season of a show is looked at for itself; one Sonarr says nothing of leaves the show as a whole.
#[tokio::test]
async fn not_stuck_looks_at_the_season_that_was_asked_for() {
    for (seasons, fine) in [
        (vec![1], true),
        (vec![4], false),
        (vec![5], true),
        (vec![1, 5], true),
        (vec![1, 4], false),
        (vec![9], true),
        (vec![], true),
    ] {
        let t = MockTransport::new().route_method(
            Method::Get,
            "/series/9",
            200,
            r#"{"id":9,"statistics":{"episodeFileCount":3,"episodeCount":13},"seasons":[
                {"seasonNumber":1,"statistics":{"episodeFileCount":3,"episodeCount":3}},
                {"seasonNumber":4,"statistics":{"episodeFileCount":0,"episodeCount":10}},
                {"seasonNumber":5,"statistics":{"episodeFileCount":0,"episodeCount":0}}]}"#,
        );
        let c = SonarrClient::new(t, base(), "k");
        assert_eq!(c.not_stuck(9, &seasons).await.unwrap(), fine, "{seasons:?}");
    }
}

#[tokio::test]
async fn radarr_names_the_day_it_holds_a_film_back_until() {
    let day = |d: &str| Some(Some(d.to_owned()));
    for (film, until) in [
        (
            r#""isAvailable":false,"minimumAvailability":"released","inCinemas":"2026-12-01T00:00:00Z","digitalRelease":"2027-02-02T00:00:00Z","physicalRelease":"2027-03-04T00:00:00Z""#,
            day("2027-02-02"),
        ),
        (
            r#""isAvailable":false,"minimumAvailability":"inCinemas","inCinemas":"2027-01-05T00:00:00Z","digitalRelease":"2027-02-02T00:00:00Z""#,
            day("2027-01-05"),
        ),
        // It waits, and nobody knows until when.
        (
            r#""isAvailable":false,"minimumAvailability":"released","inCinemas":"2026-12-01T00:00:00Z""#,
            Some(None),
        ),
        (
            r#""isAvailable":true,"digitalRelease":"2027-02-02T00:00:00Z""#,
            None,
        ),
    ] {
        let body = format!(r#"{{"id":42,"hasFile":false,{film}}}"#);
        let t = MockTransport::new().route_method(Method::Get, "/movie/42", 200, &body);
        let c = RadarrClient::new(t, base(), "k");
        assert_eq!(
            c.held_until(42, "2026-12-31").await.unwrap(),
            until,
            "{film}"
        );
    }
}

// WP-4
#[tokio::test]
async fn a_missing_user_tag_is_created_and_an_existing_one_is_reused() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/movie", 200, "[]")
        .route_method(Method::Get, "/tag", 200, r#"[{"id":2,"label":"kids"}]"#)
        .route_method(
            Method::Post,
            "/tag",
            201,
            r#"{"id":11,"label":"mara-winter"}"#,
        )
        .route_method(
            Method::Post,
            "/movie",
            201,
            &std::fs::read_to_string(fx("radarr_movie_added.json")).unwrap(),
        );
    let c = RadarrClient::new(t, base(), "k");
    let mut m = movie();
    m.user_tag = Some("mara-winter".into());
    c.add_movie(&m).await.unwrap();
    let reqs = c.mock_requests();
    let tag_post = reqs
        .iter()
        .find(|r| r.method == Method::Post && r.url.path().ends_with("/tag"))
        .unwrap();
    assert_eq!(body_of(tag_post)["label"], "mara-winter");
    let movie_post = reqs
        .iter()
        .find(|r| r.method == Method::Post && r.url.path().ends_with("/movie"))
        .unwrap();
    assert_eq!(body_of(movie_post)["tags"], serde_json::json!([3, 11]));

    // The tag is there already: nothing is created, its id is used (any letter case).
    let t = MockTransport::new()
        .route_method(Method::Get, "/movie", 200, "[]")
        .route_method(
            Method::Get,
            "/tag",
            200,
            r#"[{"id":9,"label":"Mara-Winter"}]"#,
        )
        .route_method(
            Method::Post,
            "/movie",
            201,
            &std::fs::read_to_string(fx("radarr_movie_added.json")).unwrap(),
        );
    let c = RadarrClient::new(t, base(), "k");
    c.add_movie(&m).await.unwrap();
    let reqs = c.mock_requests();
    assert!(
        !reqs
            .iter()
            .any(|r| r.method == Method::Post && r.url.path().ends_with("/tag"))
    );
    let movie_post = reqs
        .iter()
        .find(|r| r.method == Method::Post && r.url.path().ends_with("/movie"))
        .unwrap();
    assert_eq!(body_of(movie_post)["tags"], serde_json::json!([3, 9]));

    // Without the switch no tag call is made at all.
    let t = MockTransport::new()
        .route_method(Method::Get, "/movie", 200, "[]")
        .route_method(
            Method::Post,
            "/movie",
            201,
            &std::fs::read_to_string(fx("radarr_movie_added.json")).unwrap(),
        );
    let c = RadarrClient::new(t, base(), "k");
    c.add_movie(&movie()).await.unwrap();
    assert!(
        c.mock_requests()
            .iter()
            .all(|r| !r.url.path().ends_with("/tag"))
    );
}

#[tokio::test]
async fn sonarr_adds_the_user_tag_to_a_new_series() {
    let t = MockTransport::new()
        .route_method(Method::Get, "/series", 200, "[]")
        .route_method(
            Method::Get,
            "/series/lookup",
            200,
            &std::fs::read_to_string(fx("sonarr_lookup.json")).unwrap(),
        )
        .route_method(Method::Get, "/tag", 200, "[]")
        .route_method(Method::Post, "/tag", 201, r#"{"id":5,"label":"anna"}"#)
        .route_method(
            Method::Post,
            "/series",
            201,
            &std::fs::read_to_string(fx("sonarr_series_added.json")).unwrap(),
        );
    let c = SonarrClient::new(t, base(), "k");
    let mut s = series(vec![1]);
    s.user_tag = Some("anna".into());
    c.add_series(&s).await.unwrap();
    let reqs = c.mock_requests();
    let post = reqs
        .iter()
        .find(|r| r.method == Method::Post && r.url.path().ends_with("/series"))
        .unwrap();
    assert_eq!(body_of(post)["tags"], serde_json::json!([5]));
}

#[test]
fn user_names_become_tag_labels_the_services_accept() {
    use engine_requests::arr::user_tag_label;
    assert_eq!(user_tag_label("Mara Winter"), "mara-winter");
    assert_eq!(user_tag_label("  Ärger_99!! "), "aerger-99");
    assert_eq!(user_tag_label("Ünal Çelik"), "uenal-celik");
    let a = user_tag_label("李雷");
    assert!(a.starts_with("user-") && a.len() == 13);
    assert_ne!(a, user_tag_label("韩梅梅"));
    assert_eq!(a, user_tag_label("李雷"));
    assert_eq!(user_tag_label(&"a".repeat(100)).len(), 64);
}

// WISH: a download Radarr/Sonarr gave up on is dropped from their queue at once; the history says so.
#[tokio::test]
async fn radarr_history_gives_failed_downloads_with_the_reason() {
    let t = MockTransport::new().route(
        "/history",
        200,
        &std::fs::read_to_string(fx("radarr_history_failed.json")).unwrap(),
    );
    let c = RadarrClient::new(t, base(), "k");
    let f = c.failed_downloads(0).await.unwrap();
    assert_eq!(
        f.iter().map(|x| x.arr_id).collect::<Vec<_>>(),
        [42, 7, 8],
        "newest first, the grab is no failure"
    );
    assert_eq!(f[0].history_id, 312);
    assert_eq!(f[0].download_id.as_deref(), Some("SABnzbd_nzo_abc123"));
    assert_eq!(
        f[0].message.as_deref(),
        Some("Aborted, cannot be completed - https://sabnzbd.org/not-complete")
    );
    assert_eq!(
        f[1].message.as_deref(),
        Some("Download failed with a break")
    );
    assert_eq!(f[2].message, None);
    // Only rows above the mark.
    let newer = c.failed_downloads(311).await.unwrap();
    assert_eq!(newer.len(), 1);
    assert_eq!(newer[0].arr_id, 42);
    // The read asks for failed downloads, newest first.
    let seen = c.mock_requests();
    let q = seen[0].url.query().unwrap_or_default().to_owned();
    assert!(
        q.contains("eventType=4") && q.contains("sortDirection=descending"),
        "{q}"
    );
}

#[tokio::test]
async fn sonarr_history_gives_one_failure_per_series() {
    let t = MockTransport::new().route(
        "/history",
        200,
        &std::fs::read_to_string(fx("sonarr_history_failed.json")).unwrap(),
    );
    let f = SonarrClient::new(t, base(), "k")
        .failed_downloads(0)
        .await
        .unwrap();
    assert_eq!(f.len(), 1, "a season pack writes one row per episode");
    assert_eq!(
        (f[0].arr_id, f[0].history_id, f[0].message.as_deref()),
        (9, 88, Some("qBittorrent is reporting an error"))
    );
    // A service that ignored the filter does not turn a grab into a failure.
    let t = MockTransport::new().route(
        "/history",
        200,
        r#"{"records":[{"id":5,"seriesId":9,"eventType":"grabbed","data":{}}]}"#,
    );
    assert!(
        SonarrClient::new(t, base(), "k")
            .failed_downloads(0)
            .await
            .unwrap()
            .is_empty()
    );
}

// A show's seasons are separate downloads; a request for both sees them as one.
#[tokio::test]
async fn sonarr_queue_is_told_per_season_and_joins_by_the_worst() {
    use engine_requests::arr::{QueueItem, Tracked};
    let t = MockTransport::new().route(
        "/queue",
        200,
        r#"{"records":[
{"id":1,"seriesId":9,"seasonNumber":1,"size":1000.0,"sizeleft":0.0,"status":"completed","timeleft":"00:00:00","downloadId":"A"},
{"id":2,"seriesId":9,"seasonNumber":null,"episode":{"seasonNumber":2},"size":3000.0,"sizeleft":3000.0,"status":"warning",
 "timeleft":"01:00:00","trackedDownloadStatus":"warning","errorMessage":"stalled","downloadId":"B"}]}"#,
    );
    let q = SonarrClient::new(t, base(), "k").queue().await.unwrap();
    let seen: Vec<_> = q.iter().map(|q| (q.season, q.progress)).collect();
    assert_eq!(seen, [(Some(1), 100), (Some(2), 0)]);
    let all = QueueItem::joined(&q).unwrap();
    assert_eq!((all.size, all.size_left, all.progress), (4000, 3000, 25));
    assert_eq!(
        (all.tracked, all.status.as_str()),
        (Tracked::Warning, "warning")
    );
    assert_eq!(all.message.as_deref(), Some("stalled"));
    assert_eq!(all.time_left.as_deref(), Some("01:00:00"));
    assert_eq!(QueueItem::joined([]), None);
}

/// A request that was moved here learns its number by the title's id. Every entry of the answer is read: an old
/// service that does not know the filter lists all it has.
#[tokio::test]
async fn the_number_of_a_title_is_the_one_entry_with_its_id() {
    let radarr = async |body: &str| {
        let t = MockTransport::new().route_method(Method::Get, "/movie", 200, body);
        RadarrClient::new(t, base(), "k").number_of(603).await
    };
    let all = r#"[{"id":7,"tmdbId":604},{"id":42,"tmdbId":603},{"id":603,"tmdbId":605}]"#;
    assert_eq!(radarr(all).await, Ok(Some(42)));
    assert_eq!(radarr(r#"[{"id":7,"tmdbId":604}]"#).await, Ok(None));
    assert_eq!(radarr("[]").await, Ok(None));
    let twice = r#"[{"id":7,"tmdbId":603},{"id":8,"tmdbId":603}]"#;
    for doubt in [twice, r#"[{"tmdbId":603}]"#, "{}"] {
        assert_eq!(radarr(doubt).await, Err(ArrError::Parse), "{doubt}");
    }
    let t = MockTransport::new().route_method(
        Method::Get,
        "/series",
        200,
        r#"[{"id":3,"tvdbId":1},{"id":9,"tvdbId":371980}]"#,
    );
    let sonarr = SonarrClient::new(t, base(), "k");
    assert_eq!(sonarr.number_of(371_980).await, Ok(Some(9)));
}
