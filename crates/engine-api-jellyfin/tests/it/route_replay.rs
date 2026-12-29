//! Replay of every request path the Swiftly Player (and the common third-party Jellyfin apps)
//! builds, against a seeded library: no answer may be 404, 405 or 501 (a missing route).
//!
//! How `PLAYER_PATHS` was made (refresh it the same way when the Player grows a call):
//!   grep -rhoE '"[A-Z][A-Za-z]+(/[A-Za-z{}0-9_.]+)+[^"]*"' \
//!     <player checkout>/crates/swiftly-jellyfin/src \
//!     <player checkout>/App/Packages/JellyfinKit/Sources | sort -u
//!   plus the `Method::` of each call site, then ids replaced by the `{user}`, `{item}`, `{series}`,
//!   `{season}`, `{library}` placeholders below. `OTHER_APPS` comes from
//!   a survey of the clients' API calls (Jellyseerr, Swiftfin, Streamyfin, Findroid,
//!   Kodi/JellyCon, Radarr/Sonarr/autoscan).
//!
//! `data404` entries may answer 404 because the DATA does not exist in the seeded library (no
//! poster, no sprite sheet, an unknown code); they must still never answer 405 or 501.
//! Left out on purpose: `Sessions/{id}/Message|Playing/{cmd}|Playing/Stop` (remote control of
//! another device, not built), `Items/{id}/RemoteSearch/Subtitles/*` (the Player asks only when
//! `Plugins` lists a subtitle provider, and it lists none) and `Playlists/{id}/Items` (P0-7).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{Req, World, get, world};
use engine_domain::{Id, MetaRepo, PersonRow, PersonView, Result};
use serde_json::json;

/// (method, path template, data404)
const PLAYER_PATHS: &[(&str, &str, bool)] = &[
    ("GET", "/System/Info/Public", false),
    ("GET", "/System/Info", false),
    ("GET", "/Users/Public", false),
    ("GET", "/QuickConnect/Enabled", false),
    ("POST", "/QuickConnect/Initiate", false),
    ("GET", "/QuickConnect/Connect?secret=nope", true),
    ("POST", "/QuickConnect/Authorize?code=000000", true),
    ("GET", "/UserViews?userId={user}", false),
    ("GET", "/Users/{user}/Views", false),
    ("GET", "/Users/{user}", false),
    (
        "GET",
        "/Items?userId={user}&ParentId={library}&Recursive=true&IncludeItemTypes=Movie&Fields=Overview,ProviderIds,Chapters&Limit=20",
        false,
    ),
    (
        "GET",
        "/Items?userId={user}&Recursive=true&IncludeItemTypes=Movie&Genres=Drama|Crime&Years=2020&PersonIds={person}",
        false,
    ),
    (
        "GET",
        "/Items?userId={user}&Recursive=true&StudioIds={studio}&Filters=IsFavorite",
        false,
    ),
    ("GET", "/Users/{user}/Items?parentid={library}", false),
    ("GET", "/Users/{user}/Items/{item}", false),
    ("GET", "/Items/{item}?userId={user}", false),
    ("GET", "/Items/{item}?userId={user}&Fields=Chapters", false),
    (
        "GET",
        "/Items/Latest?userId={user}&ParentId={library}",
        false,
    ),
    ("GET", "/Users/{user}/Items/Latest", false),
    ("GET", "/UserItems/Resume?userId={user}", false),
    ("GET", "/Users/{user}/Items/Resume", false),
    ("GET", "/Shows/NextUp?userId={user}", false),
    ("GET", "/Shows/{series}/Seasons?userId={user}", false),
    (
        "GET",
        "/Shows/{series}/Episodes?userId={user}&seasonId={season}",
        false,
    ),
    ("GET", "/Genres?userId={user}", false),
    ("GET", "/Years?userId={user}", false),
    ("GET", "/Items/Counts?userId={user}", false),
    (
        "GET",
        "/Items/Filters?userId={user}&IncludeItemTypes=Movie&Recursive=true",
        false,
    ),
    ("POST", "/Items/{item}/PlaybackInfo?userId={user}", false),
    ("GET", "/Items/{item}/PlaybackInfo?userId={user}", false),
    ("GET", "/Items/{item}/Similar?userId={user}", false),
    ("GET", "/Items/{item}/SpecialFeatures", false),
    ("GET", "/Items/{item}/LocalTrailers", false),
    ("GET", "/Items/{item}/Ancestors", false),
    ("GET", "/Users/{user}/Items/{item}/LocalTrailers", false),
    ("GET", "/Users/{user}/Items/{item}/SpecialFeatures", false),
    ("GET", "/Items/{item}/Images/Primary", true),
    ("GET", "/Items/{item}/Images/Backdrop", true),
    ("GET", "/Users/{user}/Images/Primary", true),
    ("POST", "/Users/{user}/FavoriteItems/{item}", false),
    ("DELETE", "/Users/{user}/FavoriteItems/{item}", false),
    ("POST", "/Users/{user}/PlayedItems/{item}", false),
    ("DELETE", "/Users/{user}/PlayedItems/{item}", false),
    ("POST", "/UserItems/{item}/UserData", false),
    ("POST", "/Users/{user}/Items/{item}/UserData", false),
    ("GET", "/Sessions", false),
    ("POST", "/Sessions/Capabilities/Full", false),
    ("POST", "/Sessions/Playing", false),
    ("POST", "/Sessions/Playing/Progress", false),
    ("POST", "/Sessions/Playing/Stopped", false),
    (
        "DELETE",
        "/Videos/ActiveEncodings?deviceId=dev-1&playSessionId=x",
        false,
    ),
    ("GET", "/Videos/{item}/stream?static=true", false),
    ("GET", "/Videos/{item}/stream.mkv?static=true", false),
    ("GET", "/Videos/{item}/Trickplay/320/0.jpg", true),
    (
        "GET",
        "/DisplayPreferences/swiftly?userId={user}&client=Swiftly",
        false,
    ),
    (
        "POST",
        "/DisplayPreferences/swiftly?userId={user}&client=Swiftly",
        false,
    ),
    // Admin page of the Player (server_admin.rs) and library refresh.
    ("POST", "/Items/{item}/Refresh", false),
    ("POST", "/Library/Refresh", false),
    ("GET", "/ScheduledTasks?isHidden=false", false),
    (
        "DELETE",
        "/ScheduledTasks/Running/7738148ffcd07979c7ceb148e06b3aed",
        false,
    ),
    ("GET", "/System/Info/Storage", false),
    ("GET", "/System/Logs", false),
    ("GET", "/System/Logs/Log?name=none.log", true),
    ("POST", "/System/Restart", false),
    ("GET", "/Plugins", false),
    // Live TV probes of the Player: the server has none and must say so, not 404.
    ("GET", "/LiveTv/Info", false),
    ("GET", "/LiveTv/GuideInfo", false),
    ("GET", "/LiveTv/Channels", false),
    ("GET", "/LiveTv/Programs", false),
    ("POST", "/LiveTv/Programs", false),
    ("GET", "/LiveTv/Programs/Recommended", false),
    ("GET", "/LiveTv/Programs/nope", true),
    ("POST", "/LiveStreams/Close?liveStreamId=x", false),
];

const OTHER_APPS: &[(&str, &str, bool)] = &[
    ("GET", "/Users", false),
    ("GET", "/Library/MediaFolders", false),
    ("GET", "/Library/VirtualFolders", false),
    ("POST", "/Library/Media/Updated", false),
    ("POST", "/Library/Movies/Updated?tmdbId=603", false),
    ("POST", "/Library/Movies/Added?tmdbId=603", false),
    ("POST", "/Library/Series/Updated?tvdbId=81189", false),
    ("POST", "/Library/Series/Added?tvdbId=81189", false),
    (
        "GET",
        "/Items/Filters2?userId={user}&IncludeItemTypes=Movie",
        false,
    ),
    ("GET", "/Items/Suggestions?userId={user}", false),
    ("GET", "/Items/{item}/Intros", false),
    ("GET", "/Users/{user}/Items/{item}/Intros", false),
    (
        "GET",
        "/Search/Hints?userId={user}&searchTerm=mov&limit=10",
        false,
    ),
    ("GET", "/Persons?userId={user}&limit=20", false),
    ("GET", "/Persons/Act%20One", true), // credited on nothing visible in the seed
    ("GET", "/Studios?userId={user}", false),
    ("GET", "/Studios/Studio%20One", false),
    ("GET", "/Years/2020", false),
    ("GET", "/Shows/Upcoming?userId={user}", false),
    ("GET", "/System/Endpoint", false),
    ("GET", "/ScheduledTasks", false),
    (
        "POST",
        "/ScheduledTasks/Running/7738148ffcd07979c7ceb148e06b3aed",
        false,
    ),
];

struct FakeMeta;

fn person() -> PersonRow {
    PersonRow {
        id: Id::from_bytes([9; 16]),
        name: "Act One".into(),
        overview: None,
        birth_date: None,
        tmdb_id: None,
    }
}

impl MetaRepo for FakeMeta {
    fn apply_meta(&self, _: Id, _: engine_domain::MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(match kind {
            "genre" => vec!["Drama".into(), "Crime".into()],
            "studio" => vec!["Studio One".into()],
            _ => vec![],
        })
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
    fn persons(&self, term: &str, _: u32, _: u32) -> Result<Vec<PersonRow>> {
        Ok(
            if term.is_empty() || "act one".contains(&term.to_lowercase()) {
                vec![person()]
            } else {
                vec![]
            },
        )
    }
    fn person_by_name(&self, name: &str) -> Result<Option<PersonRow>> {
        Ok(name.eq_ignore_ascii_case("act one").then(person))
    }
    fn person(&self, id: Id) -> Result<Option<PersonRow>> {
        Ok((id == person().id).then(person))
    }
}

fn make_admin(w: &common::World) {
    use engine_domain::UserRepo;
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
}

fn fill(w: &World, uid: &str, studio: &str, t: &str) -> String {
    t.replace("{user}", uid)
        .replace("{item}", &w.movie.to_string())
        .replace("{series}", &w.series.to_string())
        .replace("{season}", &w.season1.to_string())
        .replace("{library}", &w.lib_movies.to_string())
        .replace("{person}", &person().id.to_string())
        .replace("{studio}", studio)
}

fn body_for(method: &str, path: &str, uid: &str, item: &str) -> Option<serde_json::Value> {
    if method == "GET" || method == "DELETE" {
        return None;
    }
    Some(if path.starts_with("/Sessions/Playing") {
        json!({"ItemId": item, "PositionTicks": 0, "IsPaused": false, "PlayMethod": "DirectPlay", "CanSeek": true})
    } else if path.contains("PlaybackInfo") {
        json!({"UserId": uid, "DeviceProfile": {"Name": "x"}, "EnableDirectPlay": true})
    } else if path.contains("Capabilities") {
        json!({"PlayableMediaTypes": ["Video"], "SupportedCommands": []})
    } else if path.contains("DisplayPreferences") {
        json!({"Id": "swiftly", "CustomPrefs": {}})
    } else if path.contains("UserData") {
        json!({"Played": false})
    } else {
        json!({})
    })
}

#[tokio::test]
async fn every_path_the_clients_build_is_served() {
    let w = common::world_with(|c| c.with_meta(std::sync::Arc::new(FakeMeta)));
    make_admin(&w);
    let tok = w.login("alice").await;
    let uid = w.alice.to_string();
    let studio = engine_api_jellyfin::dto::studio_id("Studio One").to_string();
    let item = w.movie.to_string();
    let mut checked = 0usize;
    let mut missing: Vec<String> = Vec::new();
    for (method, tpl, data404) in PLAYER_PATHS.iter().chain(OTHER_APPS) {
        let path = fill(&w, &uid, &studio, tpl);
        let mut req: Req<'_> = get(&path)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .token(&tok);
        if let Some(b) = body_for(method, tpl, &uid, &item) {
            req = req.json(b);
        }
        let r = w.send(req).await;
        checked += 1;
        let bad = r.status == StatusCode::METHOD_NOT_ALLOWED
            || r.status == StatusCode::NOT_IMPLEMENTED
            || (r.status == StatusCode::NOT_FOUND && !data404);
        if bad {
            missing.push(format!("{method} {tpl} -> {}", r.status));
        }
    }
    assert!(
        missing.is_empty(),
        "routes the clients call but the engine lacks:\n{}",
        missing.join("\n")
    );
    assert!(checked >= 90, "path list shrank to {checked}");
    eprintln!("replayed {checked} paths, 0 not found");
}

#[tokio::test]
async fn an_unknown_path_still_answers_404() {
    let w = world();
    let tok = w.login("alice").await;
    let r = w.send(get("/Definitely/Not/A/Route").token(&tok)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
