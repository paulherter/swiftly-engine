//! Live check of the German-show metadata paths against the real TMDB and TVmaze.
//! Run by hand: `DTV3_KEY_FILE=<file with the TMDB key> cargo test -p engine-server --test live_dtv3 -- --ignored --nocapture`
//! The key is read from the file and never printed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use engine_meta::TmdbClient;
use engine_meta::tmdb::Kind;
use swiftly_net::redact::Secret;

#[tokio::test]
#[ignore = "talks to the real TMDB and TVmaze"]
async fn german_show_paths_live() {
    let path = std::env::var("DTV3_KEY_FILE").expect("DTV3_KEY_FILE");
    let key = std::fs::read_to_string(path).unwrap().trim().to_owned();
    let c = TmdbClient::with_rate(
        engine_server::net::Transport::new().unwrap(),
        Secret::new(&key),
        "de-DE",
        "DE",
        4,
    );
    // 2: "The Battle for the Money" -> TheTVDB id (from the Jellyfin import) -> TMDB -> German title
    let tmdb = c.find_tvdb(311_581).await.unwrap().unwrap();
    let d = c.details(Kind::Tv, tmdb).await.unwrap();
    println!(
        "CASE2 find_tvdb(311581) = {tmdb}; title = {:?}",
        d.patch.title
    );
    println!(
        "CASE2 overview = {:?}",
        d.patch
            .overview
            .as_deref()
            .map(|o| o.chars().take(80).collect::<String>())
    );
    // 1/4: TV total. TMDB has no season 2026 (its seasons are numbered 1..22).
    println!(
        "CASE1 tmdb episode(14614, 2026, 34) = {:?}",
        c.episode(14_613 + 1, 2026, 34).await.map(|d| d.patch.title)
    );
    let show = c
        .tvmaze_show_id(Some(146_161), None, "TV Total", Some(1999))
        .await
        .unwrap();
    println!("CASE1 tvmaze show by tvdb 146161 = {show:?}");
    let by_name = c
        .tvmaze_show_id(None, None, "TV total", Some(2001))
        .await
        .unwrap();
    println!("CASE1 tvmaze show by exact name = {by_name:?}");
    let show = show.unwrap();
    println!(
        "CASE1 tvmaze episode 2026 E34 = {:?}",
        c.tvmaze_episode(show, 2026, 34, None).await
    );
    // 4: a placeholder on TMDB is replaced by TVmaze's real title (a 2024 episode of the same show)
    println!(
        "CASE4 tvmaze episode 2024 E43 = {:?}",
        c.tvmaze_episode(show, 2024, 43, None).await
    );
    let tba = c.tvmaze_episode(show, 2024, 42, Some("2024-12-18")).await;
    println!("CASE4 tvmaze episode 2024 E42 = {tba:?}");
    // 2b: the TVmaze route finds the German name too
    let duell = c
        .tvmaze_show_id(Some(311_581), None, "The Battle for the Money", Some(2016))
        .await
        .unwrap();
    println!("CASE2 tvmaze show by tvdb 311581 = {duell:?}");
}
