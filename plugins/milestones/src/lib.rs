//! Counts the films everybody watches to the end and tells them when it is the 10th, 25th, 50th or 100th.

#[path = "../../template/src/swiftly.rs"]
mod swiftly;

use serde_json::{Value, json};

#[used]
#[unsafe(link_section = "swiftly.manifest")]
static MANIFEST: [u8; include_bytes!("../manifest.json").len()] = *include_bytes!("../manifest.json");

/// `{n}` in the setting stands for the number.
const TEXT: &str = "Film number {n} watched";

/// 10, 25, 50, and every full hundred.
fn is_milestone(n: u64) -> bool {
    matches!(n, 10 | 25 | 50) || (n > 0 && n.is_multiple_of(100))
}

#[unsafe(no_mangle)]
extern "C" fn on_event(ptr: *mut u8, len: usize) -> i32 {
    let e = swiftly::event(ptr, len);
    if e["ItemType"] != "Movie" || e["PlayedToCompletion"] != true {
        return 0;
    }
    let Some(person) = e["UserId"].as_str() else {
        return 0;
    };
    // The number and the last film of every person: stopping twice in the credits counts once.
    let before: Value = swiftly::load(person)
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if before["last"] == e["ItemId"] {
        return 0;
    }
    let n = before["n"].as_u64().unwrap_or(0) + 1;
    if swiftly::save(person, &json!({"n": n, "last": e["ItemId"]}).to_string()).is_err() {
        return 1;
    }
    if is_milestone(n) {
        let settings = swiftly::settings();
        let text = settings["text"].as_str().unwrap_or(TEXT).replace("{n}", &n.to_string());
        if let Err(why) = swiftly::act(json!({"type": "notify", "text": text})) {
            swiftly::log("warn", &format!("no notice: {why}"));
        }
    }
    0
}
