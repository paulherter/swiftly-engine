//! Sends every film somebody watched to the end as JSON to an address of your choice. What does not
//! arrive waits in the store and goes along with the next film.

#[path = "../../template/src/swiftly.rs"]
mod swiftly;

use serde_json::{Value, json};

#[used]
#[unsafe(link_section = "swiftly.manifest")]
static MANIFEST: [u8; include_bytes!("../manifest.json").len()] = *include_bytes!("../manifest.json");

/// Films that wait at most; the oldest go first.
const WAITING: usize = 100;

#[unsafe(no_mangle)]
extern "C" fn on_event(ptr: *mut u8, len: usize) -> i32 {
    let e = swiftly::event(ptr, len);
    if e["ItemType"] != "Movie" || e["PlayedToCompletion"] != true {
        return 0;
    }
    let settings = swiftly::settings();
    let mut film = json!({"title": e["ItemName"], "ids": e["ProviderIds"], "at": e["UtcTimestamp"]});
    if settings["names"] == true {
        film["user"] = e["UserName"].clone();
    }
    let mut films: Vec<Value> = swiftly::load("waiting")
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    films.push(film);
    films.drain(..films.len().saturating_sub(WAITING));

    let mut headers = json!({"Content-Type": "application/json"});
    if let Some(key) = settings["key"].as_str() {
        headers["Authorization"] = json!(format!("Bearer {key}"));
    }
    let sent = swiftly::http(json!({
        "method": "POST",
        "url": settings["address"],
        "headers": headers,
        "body": json!({"films": films}).to_string(),
    }));
    match sent {
        Ok(a) if (200..300).contains(&a["status"].as_i64().unwrap_or(0)) => {
            swiftly::log("info", &format!("sent: {}", films.len()));
            films.clear();
        }
        Ok(a) => swiftly::log("warn", &format!("answered {}, kept for later", a["status"])),
        Err(why) => swiftly::log("warn", &format!("{why}, kept for later")),
    }
    match swiftly::save("waiting", &json!(films).to_string()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
