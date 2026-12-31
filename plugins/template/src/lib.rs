//! A plugin to start from: it tells whoever finished a title so.

mod swiftly;

use serde_json::json;

/// What the plugin is and asks for goes into the file itself.
#[used]
#[unsafe(link_section = "swiftly.manifest")]
static MANIFEST: [u8; include_bytes!("../manifest.json").len()] = *include_bytes!("../manifest.json");

/// Called once for every event of the manifest. 0 = fine, anything else counts as a failure.
#[unsafe(no_mangle)]
extern "C" fn on_event(ptr: *mut u8, len: usize) -> i32 {
    let event = swiftly::event(ptr, len);
    if event["PlayedToCompletion"] != true {
        return 0;
    }
    let settings = swiftly::settings();
    let greeting = settings["greeting"].as_str().unwrap_or("Seen to the end:");
    let title = event["ItemName"].as_str().unwrap_or("?");
    match swiftly::act(json!({"type": "notify", "text": format!("{greeting} {title}")})) {
        Ok(()) => 0,
        Err(why) => {
            swiftly::log("error", &format!("no notice: {why}"));
            1
        }
    }
}
