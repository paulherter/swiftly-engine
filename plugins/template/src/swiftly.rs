//! The few lines between a plugin and Swiftly Engine (host API 1). Copy this file as it is.
//! Everything the server offers is one JSON text in and one out, see docs/plugins.md.
#![allow(dead_code)]

use serde_json::{Value, json};

#[link(wasm_import_module = "swiftly")]
unsafe extern "C" {
    fn call(ptr: *const u8, len: usize) -> usize;
    fn take(ptr: *mut u8, len: usize) -> usize;
}

/// The server asks for room before it hands over an event.
#[unsafe(no_mangle)]
extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::leak(vec![0u8; len].into_boxed_slice()).as_mut_ptr()
}

/// The event behind the two numbers of `on_event`.
pub fn event(ptr: *mut u8, len: usize) -> Value {
    // SAFETY: the server wrote `len` bytes into the room that `alloc(len)` gave it.
    let text = unsafe { std::slice::from_raw_parts(ptr, len) };
    serde_json::from_slice(text).unwrap_or_default()
}

/// Asks the server. `Err` holds one word, `host_not_allowed` for example.
pub fn ask(request: Value) -> Result<Value, String> {
    let text = request.to_string();
    // SAFETY: both calls get memory of this plugin and its real length.
    let answer = unsafe {
        let mut room = vec![0u8; call(text.as_ptr(), text.len())];
        let n = take(room.as_mut_ptr(), room.len());
        room.truncate(n);
        room
    };
    let v: Value = serde_json::from_slice(&answer).map_err(|_| "no_answer")?;
    match v["ok"].as_bool() {
        Some(true) => Ok(v),
        _ => Err(v["error"].as_str().unwrap_or("no_answer").to_owned()),
    }
}

/// A line in the log on the page of the plugin. `level`: info, warn or error.
pub fn log(level: &str, text: &str) {
    let _ = ask(json!({"op": "log", "level": level, "text": text}));
}

/// The settings an administrator filled in, by key.
pub fn settings() -> Value {
    ask(json!({"op": "settings"})).map_or(Value::Null, |mut v| v["settings"].take())
}

/// Reads from the store of the plugin.
pub fn load(key: &str) -> Option<String> {
    let v = ask(json!({"op": "kv_get", "key": key})).ok()?;
    v["value"].as_str().map(str::to_owned)
}

/// Writes to the store. It is kept only when `on_event` returns 0.
pub fn save(key: &str, value: &str) -> Result<(), String> {
    ask(json!({"op": "kv_set", "key": key, "value": value})).map(|_| ())
}

/// `{type: "notify", text: "..."}` and the other actions.
pub fn act(action: Value) -> Result<(), String> {
    ask(json!({"op": "action", "action": action})).map(|_| ())
}

/// Sends a request; the answer has `status`, `contentType` and `body`.
pub fn http(request: Value) -> Result<Value, String> {
    ask(json!({"op": "http", "request": request}))
}
