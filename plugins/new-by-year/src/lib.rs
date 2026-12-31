//! Puts every new film into a collection of the year it came into the library: "New in 2027".

#[path = "../../template/src/swiftly.rs"]
mod swiftly;

use serde_json::json;

#[used]
#[unsafe(link_section = "swiftly.manifest")]
static MANIFEST: [u8; include_bytes!("../manifest.json").len()] = *include_bytes!("../manifest.json");

/// `{year}` in the setting stands for the year.
const NAME: &str = "New in {year}";

#[unsafe(no_mangle)]
extern "C" fn on_event(ptr: *mut u8, len: usize) -> i32 {
    let e = swiftly::event(ptr, len);
    let year = e["UtcTimestamp"].as_str().and_then(|t| t.get(..4));
    let (Some(year), "Movie") = (year, e["ItemType"].as_str().unwrap_or("")) else {
        return 0;
    };
    let settings = swiftly::settings();
    let name = settings["name"].as_str().unwrap_or(NAME).replace("{year}", year);
    let title = e["ItemName"].as_str().unwrap_or("?");
    match swiftly::act(json!({"type": "add_to_collection", "collection": name})) {
        Ok(()) => {
            swiftly::log("info", &format!("{title}: {name}"));
            0
        }
        // The film may be gone again: nothing this plugin can do about it.
        Err(why) => {
            swiftly::log("warn", &format!("{title}: {why}"));
            0
        }
    }
}
