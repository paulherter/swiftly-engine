//! Extension doors (plugin system option B, layer 1), the server side of
//! `engine_api_swiftly::ExtHooks`:
//!
//! - Inbound: `POST /swiftly/v1/hooks/{token}` starts one action of a fixed list (scan
//!   everything, scan one library, read one title again). The token is the only key (the caller
//!   is a script, it cannot sign in): 32 random bytes, shown once, kept only as a blake3 hash,
//!   compared in constant time over all rows, rate limited, and never written to a log. A wrong
//!   token is 401 and counts against one shared limit (429 beyond it).
//! - Outbound on a schedule: an admin-made webhook the server sends hourly or daily through the
//!   same guarded sender as the notification targets (no redirect, no proxy, refused addresses
//!   never connect). The address is sealed at rest and masked in the API.
//!
//! Both lists live in the settings table (`hooks.inbound`, `hooks.scheduled`): small, admin-only,
//! no migration needed (reason: a side table gives no gain for at most 20 rows).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use engine_auth::{Limit, RateLimiter, hash_token};
use engine_core::Core;
use engine_db::Store;
use engine_domain::{EngineError, Id, LibraryRepo, NotifyKind, SettingRepo};
use engine_notify::Outcome;
use engine_requests::crypto::Seal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::scanner::LibraryScanner;
use crate::tasks::TaskBoard;

const INBOUND_KEY: &str = "hooks.inbound";
const SCHEDULED_KEY: &str = "hooks.scheduled";
/// The task board entry that shows the scheduled calls.
pub const TASK_KEY: &str = "external-calls";
const MAX_ROWS: usize = 20;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// The fixed list of things an inbound call can start. Nothing else is ever reachable from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    ScanAll,
    ScanLibrary { library: Id },
    RefreshItem { item: Id },
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Action::ScanAll => "scan_all",
            Action::ScanLibrary { .. } => "scan_library",
            Action::RefreshItem { .. } => "refresh_item",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InRow {
    id: Id,
    name: String,
    /// Hex blake3 of the token; the token itself is never stored.
    hash: String,
    action: Action,
    created_at: i64,
    last_used_at: Option<i64>,
    last_result: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Every {
    Hourly,
    Daily,
}

impl Every {
    fn ms(self) -> i64 {
        match self {
            Every::Hourly => HOUR_MS,
            Every::Daily => DAY_MS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SchedRow {
    id: Id,
    name: String,
    /// The address, sealed (hex of the blob); the id is the AAD.
    url_sealed: String,
    /// Masked address for the admin list.
    url_masked: String,
    every: Every,
    payload: Option<Value>,
    created_at: i64,
    last_run_at: Option<i64>,
    last_ok: Option<bool>,
    last_message: Option<String>,
}

impl SchedRow {
    /// Due when a whole interval passed since the last run (or since it was made). No wall-clock
    /// times: the server does not know the admin's zone (reason: keep it simple).
    fn due(&self, now: i64) -> bool {
        let last = self.last_run_at.unwrap_or(self.created_at);
        // A time in the future is from a clock that ran ahead.
        last > now || last + self.every.ms() <= now
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Equal without leaking where the first difference is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn name_ok(name: &str) -> Result<String, EngineError> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 80 || n.chars().any(char::is_control) {
        return Err(EngineError::invalid("name", "needs 1 to 80 characters"));
    }
    Ok(n.to_owned())
}

pub struct ExtService {
    store: Store,
    core: Core,
    scanner: Arc<dyn LibraryScanner>,
    seal: Seal,
    tasks: TaskBoard,
    /// Serialises read-modify-write of the two lists.
    lists: Mutex<()>,
    /// A wrong token; one hook. What others try never counts for a right one.
    bad: RateLimiter,
    per: RateLimiter,
}

/// Why an inbound call did not run.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Unauthorized,
    TooMany,
    NotFound,
    Failed,
}

impl ExtService {
    pub fn new(
        store: Store,
        core: Core,
        scanner: Arc<dyn LibraryScanner>,
        master: &[u8],
        tasks: TaskBoard,
    ) -> Arc<Self> {
        tasks.register(crate::tasks::Def::new(
            TASK_KEY,
            "Geplante Aufrufe",
            "Wartung",
            "Schickt die Webhooks, die ein Administrator stündlich oder täglich eingerichtet hat.",
            engine_api_jellyfin::tasks::TaskTrigger::Interval { secs: 3600 },
            "Stündlich oder täglich, je nach Eintrag",
        ));
        Arc::new(ExtService {
            store,
            core,
            scanner,
            seal: Seal::new(master),
            tasks,
            lists: Mutex::new(()),
            bad: RateLimiter::new(Limit::per_minute(20), 4),
            per: RateLimiter::new(Limit::per_minute(6), 64),
        })
    }

    /// An error is not an empty list: whoever writes the list back would delete all of it.
    fn read<T: for<'a> Deserialize<'a>>(&self, list: &str) -> engine_domain::Result<Vec<T>> {
        let Some(v) = SettingRepo::get(&self.store, list)? else {
            return Ok(Vec::new());
        };
        serde_json::from_value(v).map_err(|e| {
            tracing::error!(error = %e, list, "the stored list can not be read, it is left alone");
            EngineError::Db(format!("{list} can not be read"))
        })
    }

    fn write<T: Serialize>(&self, key: &str, rows: &[T]) -> engine_domain::Result<()> {
        SettingRepo::set(&self.store, key, json!(rows), crate::now_ms())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lists.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ---- inbound ----

    /// Runs the action of the hook this token belongs to. Blocking.
    pub fn call(&self, token: &str) -> Result<Value, Refused> {
        let (now, steady) = (crate::now_ms(), self.core.steady_now());
        let want = hash_token(token);
        // Walk every row (no early exit) so the time does not tell which row matched.
        let rows: Vec<InRow> = self.read(INBOUND_KEY).map_err(|_| Refused::Failed)?;
        let mut hit: Option<&InRow> = None;
        for r in &rows {
            if same(&r.hash, &want) {
                hit = Some(r);
            }
        }
        let Some(row) = hit else {
            return Err(if self.bad.check("bad", steady).is_err() {
                Refused::TooMany
            } else {
                Refused::Unauthorized
            });
        };
        if self.per.check(&row.id.to_string(), steady).is_err() {
            return Err(Refused::TooMany);
        }
        let result = self.run(row.action);
        let msg = match &result {
            Ok(()) => "started".to_owned(),
            Err(Refused::NotFound) => "the target is gone".to_owned(),
            Err(_) => "failed".to_owned(),
        };
        {
            let _g = self.lock();
            let mut rows: Vec<InRow> = self.read(INBOUND_KEY).unwrap_or_default();
            if let Some(r) = rows.iter_mut().find(|r| r.id == row.id) {
                r.last_used_at = Some(now);
                r.last_result = Some(msg);
                let _ = self.write(INBOUND_KEY, &rows);
            }
        }
        result.map(|()| json!({"ok": true, "action": row.action.name()}))
    }

    fn run(&self, action: Action) -> Result<(), Refused> {
        match action {
            Action::ScanAll => {
                let s = Arc::clone(&self.scanner);
                spawn("hook-scan-all", move || s.scan_all());
            }
            Action::ScanLibrary { library } => {
                LibraryRepo::get(&self.store, library).map_err(|_| Refused::NotFound)?;
                let s = Arc::clone(&self.scanner);
                spawn("hook-scan-library", move || s.scan_library(library));
            }
            Action::RefreshItem { item } => {
                let s = self.core.service_session().map_err(|_| Refused::Failed)?;
                let lib = self
                    .core
                    .item(&s, item)
                    .map_err(|_| Refused::NotFound)?
                    .row
                    .library_id;
                let folders = self
                    .core
                    .refresh_item(&s, item, false)
                    .map_err(|_| Refused::Failed)?;
                let sc = Arc::clone(&self.scanner);
                if folders.is_empty() {
                    spawn("hook-refresh", move || sc.scan_library(lib));
                } else {
                    spawn("hook-refresh", move || sc.scan_paths(&folders));
                }
            }
        }
        Ok(())
    }

    // ---- scheduled ----

    fn deliver(&self, row: &SchedRow) -> (bool, String) {
        let Some(url) = unhex(&row.url_sealed).and_then(|b| self.seal.open(&b, row.id.as_bytes()))
        else {
            return (false, "the saved address cannot be read".into());
        };
        let Ok(client) = engine_notify::http_client() else {
            return (false, "cannot start the HTTP client".into());
        };
        let body = json!({
            "NotificationType": "ScheduledCall",
            "Event": "scheduled_call",
            "ServerName": "Swiftly",
            "ServerVersion": crate::VERSION,
            "UtcTimestamp": engine_notify::rfc3339(crate::now_ms()),
            "Name": row.name,
            "Payload": row.payload.clone().unwrap_or(Value::Null),
        });
        let out = tokio::runtime::Handle::current().block_on(async {
            tokio::time::timeout(
                Duration::from_secs(15),
                engine_notify::post_json(&client, &url, &body),
            )
            .await
        });
        match out {
            Ok(Outcome::Delivered(s)) => (true, format!("delivered ({s})")),
            Ok(Outcome::Fail(m)) | Ok(Outcome::Retry { message: m, .. }) => (false, m),
            Err(_) => (false, "timeout".into()),
        }
    }

    fn record(&self, id: Id, at: i64, ok: bool, message: &str) {
        let _g = self.lock();
        let mut rows: Vec<SchedRow> = self.read(SCHEDULED_KEY).unwrap_or_default();
        if let Some(r) = rows.iter_mut().find(|r| r.id == id) {
            r.last_run_at = Some(at);
            r.last_ok = Some(ok);
            r.last_message = Some(message.chars().take(200).collect());
            let _ = self.write(SCHEDULED_KEY, &rows);
        }
    }

    /// Sends every call that is due. Blocking; the loop calls it once a minute.
    pub fn run_due(&self) {
        let now = crate::now_ms();
        let due: Vec<SchedRow> = self
            .read::<SchedRow>(SCHEDULED_KEY)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.due(now))
            .collect();
        if due.is_empty() {
            return;
        }
        let guard = self.tasks.begin(TASK_KEY);
        let mut failed = Vec::new();
        for r in &due {
            let (ok, msg) = self.deliver(r);
            self.record(r.id, now, ok, &msg);
            if !ok {
                failed.push(format!("{}: {msg}", r.name));
            }
        }
        if let Some(g) = guard {
            g.finish(if failed.is_empty() {
                Ok(())
            } else {
                Err(failed.join("; "))
            });
        }
    }

    /// The once-a-minute loop. Inside the runtime.
    pub fn spawn_loop(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            // First look after a minute, so a restart does not fire before the server is up.
            tokio::time::sleep(Duration::from_secs(60)).await;
            loop {
                let m = Arc::clone(&me);
                let _ = crate::isolate::supervised("scheduled calls", move || m.run_due()).await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(f);
}

impl engine_api_swiftly::ExtHooks for ExtService {
    fn inbound_list(&self) -> engine_domain::Result<Value> {
        let rows: Vec<InRow> = self.read(INBOUND_KEY)?;
        Ok(json!({"hooks": rows.iter().map(|r| json!({
            "id": r.id, "name": r.name, "action": r.action,
            "createdAt": r.created_at, "lastUsedAt": r.last_used_at, "lastResult": r.last_result,
        })).collect::<Vec<_>>()}))
    }

    fn inbound_create(&self, name: &str, action: &Value) -> engine_domain::Result<Value> {
        let name = name_ok(name)?;
        let action: Action = serde_json::from_value(action.clone()).map_err(|_| {
            EngineError::invalid(
                "action",
                "use {type: scan_all}, {type: scan_library, library} or {type: refresh_item, item}",
            )
        })?;
        match action {
            Action::ScanLibrary { library } => {
                LibraryRepo::get(&self.store, library)
                    .map_err(|_| EngineError::invalid("action", "no such library"))?;
            }
            Action::RefreshItem { item } => {
                let s = self.core.service_session()?;
                self.core
                    .item(&s, item)
                    .map_err(|_| EngineError::invalid("action", "no such item"))?;
            }
            Action::ScanAll => {}
        }
        let _g = self.lock();
        let mut rows: Vec<InRow> = self.read(INBOUND_KEY)?;
        if rows.len() >= MAX_ROWS {
            return Err(EngineError::invalid("name", "too many hooks (20 at most)"));
        }
        let token = hex(&rand::random::<[u8; 32]>());
        let row = InRow {
            id: engine_auth::fresh_id(),
            name,
            hash: hash_token(&token),
            action,
            created_at: crate::now_ms(),
            last_used_at: None,
            last_result: None,
        };
        let out = json!({
            "id": row.id, "name": row.name, "action": row.action, "createdAt": row.created_at,
            "token": token, "url": format!("/swiftly/v1/hooks/{token}"),
        });
        rows.push(row);
        self.write(INBOUND_KEY, &rows)?;
        Ok(out)
    }

    fn inbound_delete(&self, id: Id) -> engine_domain::Result<()> {
        let _g = self.lock();
        let mut rows: Vec<InRow> = self.read(INBOUND_KEY)?;
        let n = rows.len();
        rows.retain(|r| r.id != id);
        if rows.len() == n {
            return Err(EngineError::NotFound);
        }
        self.write(INBOUND_KEY, &rows)
    }

    fn scheduled_list(&self) -> engine_domain::Result<Value> {
        let rows: Vec<SchedRow> = self.read(SCHEDULED_KEY)?;
        Ok(json!({"calls": rows.iter().map(|r| json!({
            "id": r.id, "name": r.name, "url": r.url_masked, "every": r.every,
            "payload": r.payload, "createdAt": r.created_at, "lastRunAt": r.last_run_at,
            "lastOk": r.last_ok, "lastMessage": r.last_message,
        })).collect::<Vec<_>>()}))
    }

    fn scheduled_create(
        &self,
        name: &str,
        url: &str,
        every: &str,
        payload: Option<&Value>,
    ) -> engine_domain::Result<Value> {
        let name = name_ok(name)?;
        let every: Every = serde_json::from_value(json!(every))
            .map_err(|_| EngineError::invalid("every", "use hourly or daily"))?;
        let parsed = engine_notify::check_target_url(NotifyKind::Webhook, url.trim())
            .map_err(|e| EngineError::invalid("url", e))?;
        if let Some(p) = payload
            && (!p.is_object() || p.to_string().len() > 4096)
        {
            return Err(EngineError::invalid(
                "payload",
                "a JSON object of at most 4 KiB",
            ));
        }
        let _g = self.lock();
        let mut rows: Vec<SchedRow> = self.read(SCHEDULED_KEY)?;
        if rows.len() >= MAX_ROWS {
            return Err(EngineError::invalid("name", "too many calls (20 at most)"));
        }
        let id = engine_auth::fresh_id();
        let row = SchedRow {
            id,
            name,
            url_sealed: hex(&self.seal.seal(parsed.as_str(), id.as_bytes())),
            url_masked: engine_notify::mask_url(&parsed),
            every,
            payload: payload.cloned(),
            created_at: crate::now_ms(),
            last_run_at: None,
            last_ok: None,
            last_message: None,
        };
        let out =
            json!({"id": row.id, "name": row.name, "url": row.url_masked, "every": row.every});
        rows.push(row);
        self.write(SCHEDULED_KEY, &rows)?;
        Ok(out)
    }

    fn scheduled_delete(&self, id: Id) -> engine_domain::Result<()> {
        let _g = self.lock();
        let mut rows: Vec<SchedRow> = self.read(SCHEDULED_KEY)?;
        let n = rows.len();
        rows.retain(|r| r.id != id);
        if rows.len() == n {
            return Err(EngineError::NotFound);
        }
        self.write(SCHEDULED_KEY, &rows)
    }

    fn scheduled_run(&self, id: Id) -> engine_domain::Result<Value> {
        let row = self
            .read::<SchedRow>(SCHEDULED_KEY)?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or(EngineError::NotFound)?;
        let (ok, message) = self.deliver(&row);
        self.record(id, crate::now_ms(), ok, &message);
        Ok(json!({"ok": ok, "message": message}))
    }
}

async fn inbound(
    State(svc): State<Arc<ExtService>>,
    UrlPath(token): UrlPath<String>, // lint-security: allow SEC-26 (opaque hook token, hashed and compared, never a file path)
) -> Response {
    // A token has a fixed shape; anything else is a plain 401 without a lookup.
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let work = tokio::task::spawn_blocking(move || svc.call(&token));
    match tokio::time::timeout(Duration::from_secs(30), work).await {
        Ok(Ok(Ok(v))) => axum::Json(v).into_response(),
        Ok(Ok(Err(Refused::Unauthorized))) => StatusCode::UNAUTHORIZED.into_response(),
        Ok(Ok(Err(Refused::TooMany))) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        Ok(Ok(Err(Refused::NotFound))) => StatusCode::NOT_FOUND.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /swiftly/v1/hooks/{token}`, to be merged into the server's router. The body is ignored
/// (and never read beyond 1 KiB).
pub fn router(svc: Arc<ExtService>) -> Router {
    Router::new()
        .route("/swiftly/v1/hooks/{token}", post(inbound))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(svc)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn row(every: Every, created: i64, last: Option<i64>) -> SchedRow {
        SchedRow {
            id: Id::from_bytes([1; 16]),
            name: "n".into(),
            url_sealed: String::new(),
            url_masked: String::new(),
            every,
            payload: None,
            created_at: created,
            last_run_at: last,
            last_ok: None,
            last_message: None,
        }
    }

    #[test]
    fn hourly_and_daily_are_due_after_a_whole_interval() {
        let h = row(Every::Hourly, 0, None);
        assert!(!h.due(HOUR_MS - 1) && h.due(HOUR_MS));
        let d = row(Every::Daily, 0, Some(1000));
        assert!(!d.due(DAY_MS) && d.due(DAY_MS + 1000));
        // Sent while the clock ran ahead: it does not wait until that day comes.
        assert!(row(Every::Daily, 0, Some(3650 * DAY_MS)).due(DAY_MS));
    }

    struct NoScan;
    impl LibraryScanner for NoScan {
        fn scan_all(&self) {}
        fn scan_library(&self, _: Id) {}
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    /// A list that can not be read right now is not an empty one: a new row must not replace it.
    /// However many wrong tokens come, the right one starts its action.
    #[test]
    fn a_right_token_passes_whatever_others_tried() {
        use engine_api_swiftly::ExtHooks;
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(&d.path().join("engine.db"), engine_db::DbOptions::default());
        let store = store.unwrap();
        let core = Core::new(
            engine_core::Repos::from_one(store.clone()),
            engine_core::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        );
        let tasks = TaskBoard::new(Arc::new(crate::clock::SystemClock), None);
        let svc = ExtService::new(store, core, Arc::new(NoScan), b"key", tasks);
        let made = svc.inbound_create("scan", &json!({"type": "scan_all"}));
        let made = serde_json::to_value(made.unwrap()).unwrap();
        let token = made["token"].as_str().unwrap();
        let wrong = "0".repeat(64);
        let tries: Vec<_> = (0..200).map(|_| svc.call(&wrong)).collect();
        assert_eq!(tries[0], Err(Refused::Unauthorized));
        assert_eq!(tries[199], Err(Refused::TooMany));
        assert!(svc.call(token).is_ok());
    }

    #[test]
    fn a_new_hook_never_replaces_a_list_that_can_not_be_read() {
        use engine_api_swiftly::ExtHooks;
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(&d.path().join("engine.db"), engine_db::DbOptions::default());
        let store = store.unwrap();
        let core = Core::new(
            engine_core::Repos::from_one(store.clone()),
            engine_core::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        );
        let tasks = TaskBoard::new(Arc::new(crate::clock::SystemClock), None);
        let svc = ExtService::new(store.clone(), core, Arc::new(NoScan), b"key", tasks);
        let action = json!({"type": "scan_all"});
        svc.inbound_create("first", &action).unwrap();
        let mut rows = SettingRepo::get(&store, INBOUND_KEY).unwrap().unwrap();
        rows[0]["action"] = json!({"type": "of_a_later_version"});
        SettingRepo::set(&store, INBOUND_KEY, rows.clone(), 1).unwrap();
        assert!(svc.inbound_create("second", &action).is_err());
        assert_eq!(
            SettingRepo::get(&store, INBOUND_KEY).unwrap(),
            Some(rows),
            "the hooks that were there are still there"
        );
        // The same for the scheduled calls.
        let odd = json!([{"name": "of a later version"}]);
        SettingRepo::set(&store, SCHEDULED_KEY, odd.clone(), 1).unwrap();
        let new = svc.scheduled_create("x", "https://example.org/hook", "daily", None);
        assert!(new.is_err());
        assert_eq!(SettingRepo::get(&store, SCHEDULED_KEY).unwrap(), Some(odd));
    }

    #[test]
    fn hex_round_trips_and_tokens_compare_exactly() {
        assert_eq!(unhex(&hex(&[0, 15, 255])), Some(vec![0, 15, 255]));
        assert_eq!(unhex("abc"), None);
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
