//! slskd (Soulseek) client for music requests. slskd is the admin's own daemon: the engine never
//! ships Soulseek, it only talks to the REST API of the slskd the admin connected (`/api/v0`,
//! header `X-API-Key`). Same transport rules as the arr clients (one origin, no redirects, capped
//! answers). Shapes follow slskd's `SearchesController` and `TransfersController`.
//!
//! Facts about the real API that shape this file:
//! - `POST /searches` answers only when the search is over (it runs `searchTimeout` ms), and a
//!   second search while one runs answers 429. The client picks the search id itself, so a
//!   timed-out POST can still be read back with `GET /searches/{id}`.
//! - Search responses name a file by its Soulseek path (backslashes). `extension` is usually
//!   empty, so the extension is read from the name. `lockedFiles` are listed apart.
//! - `POST /transfers/downloads/{username}` takes `[{filename,size}]` (the batch route exists
//!   only in newer slskd) and answers 201 with `{enqueued, failed}`; 429 while another enqueue
//!   runs.
//! - Transfer `state` is a flag text such as `Completed, Succeeded` or `Queued, Remotely`.

use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method, Url};

use crate::arr::{ArrError, ArrHttp, Fut};
use crate::net::{ArrTransport, parse_base_url};

/// How long slskd searches the network, in milliseconds (its default is 15 000).
pub const SEARCH_MS: u32 = 12_000;

/// What the test route shows: who slskd is and whether it is on the Soulseek network.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdStatus {
    pub version: String,
    pub connected: bool,
    pub logged_in: bool,
    pub username: Option<String>,
}

/// One file of a search response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFile {
    /// The Soulseek path, backslash separated.
    pub filename: String,
    pub size: u64,
    /// Seconds, when the peer reported it.
    pub length: Option<u32>,
    pub bit_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub vbr: Option<bool>,
}

impl SearchFile {
    /// Lower-case extension of the file name (`flac`, `mp3`), empty if none.
    pub fn ext(&self) -> String {
        base_name(&self.filename)
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default()
    }
}

/// One peer's answer to a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerResponse {
    pub username: String,
    /// Bytes per second.
    pub upload_speed: u64,
    pub queue_length: u64,
    pub free_slot: bool,
    pub files: Vec<SearchFile>,
    /// Files the peer shares only with privileged users: they can not be downloaded.
    pub locked: Vec<SearchFile>,
}

/// The last part of a Soulseek (or local) path.
pub fn base_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// What a transfer is doing, reduced to what the grab needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferStatus {
    /// Requested, queued here or at the peer, or starting.
    Waiting,
    InProgress,
    Succeeded,
    /// Ended without the file (cancelled, timed out, errored, rejected, aborted).
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub id: String,
    pub username: String,
    /// The remote (Soulseek) path.
    pub filename: String,
    pub size: u64,
    pub bytes: u64,
    pub status: TransferStatus,
}

/// `POST /transfers/downloads/{username}`: what slskd took and what it refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Enqueued {
    pub enqueued: Vec<Transfer>,
    pub failed: usize,
}

/// What the music requests need from slskd.
pub trait SlskdApi: Send + Sync {
    fn status(&self) -> Fut<'_, SlskdStatus>;
    /// Runs one network search and returns every peer response (the search is deleted after).
    fn search(&self, text: &str) -> Fut<'_, Vec<PeerResponse>>;
    fn enqueue(&self, username: &str, files: &[(String, u64)]) -> Fut<'_, Enqueued>;
    /// Every download from this user slskd still lists; none known is an empty list.
    fn downloads(&self, username: &str) -> Fut<'_, Vec<Transfer>>;
    /// Cancels the transfer and removes it from slskd's list; a transfer that is gone is fine.
    fn cancel(&self, username: &str, id: &str) -> Fut<'_, ()>;
}

pub trait SlskdConnector: Send + Sync {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn SlskdApi>, ArrError>;
}

pub struct HttpSlskdConnector;

impl SlskdConnector for HttpSlskdConnector {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn SlskdApi>, ArrError> {
        let base = parse_base_url(url).map_err(ArrError::Invalid)?;
        let t = ArrTransport::new(&base).map_err(|_| ArrError::Network("no HTTP client".into()))?;
        Ok(Box::new(SlskdClient::new(t, base, key)))
    }
}

/// The sentence an admin sees for a failed slskd call.
pub fn user_text(e: &ArrError) -> String {
    match e {
        ArrError::NotFound => "Unter dieser Adresse antwortet kein slskd.".into(),
        ArrError::Parse => "Die Antwort passt nicht zu slskd. Stimmt die Adresse?".into(),
        ArrError::Http(429, _) => {
            "slskd ist gerade beschäftigt. Es wird später nochmal versucht.".into()
        }
        ArrError::Http(code, _) => format!("slskd antwortet mit Fehler {code}."),
        o => o.user_text(),
    }
}

pub struct SlskdClient<T> {
    h: ArrHttp<T>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

fn u(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

fn u32_of(v: &Value, k: &str) -> Option<u32> {
    u(v, k).map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn parse_file(v: &Value) -> Option<SearchFile> {
    Some(SearchFile {
        filename: s(v, "filename").filter(|f| !f.is_empty())?,
        size: u(v, "size")?,
        length: u32_of(v, "length"),
        bit_rate: u32_of(v, "bitRate"),
        bit_depth: u32_of(v, "bitDepth"),
        sample_rate: u32_of(v, "sampleRate"),
        vbr: v.get("isVariableBitRate").and_then(Value::as_bool),
    })
}

/// `GET /searches/{id}/responses`: an array of peer responses. Entries without a user name or
/// without any file are dropped.
pub fn parse_responses(v: &Value) -> Result<Vec<PeerResponse>, ArrError> {
    let list = v.as_array().ok_or(ArrError::Parse)?;
    let files = |r: &Value, k: &str| -> Vec<SearchFile> {
        r.get(k)
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(parse_file).collect())
            .unwrap_or_default()
    };
    Ok(list
        .iter()
        .filter_map(|r| {
            let r = PeerResponse {
                username: s(r, "username").filter(|n| !n.is_empty())?,
                upload_speed: u(r, "uploadSpeed").unwrap_or(0),
                queue_length: u(r, "queueLength").unwrap_or(0),
                free_slot: r
                    .get("hasFreeUploadSlot")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                files: files(r, "files"),
                locked: files(r, "lockedFiles"),
            };
            (!r.files.is_empty() || !r.locked.is_empty()).then_some(r)
        })
        .collect())
}

/// The `state` text of a transfer (`Completed, Succeeded`, `Queued, Remotely`, ...).
pub fn parse_status(state: &str) -> TransferStatus {
    let has = |w: &str| state.split([',', ' ']).any(|t| t.eq_ignore_ascii_case(w));
    if has("Completed") {
        if has("Succeeded") {
            return TransferStatus::Succeeded;
        }
        let why = ["Cancelled", "TimedOut", "Errored", "Rejected", "Aborted"]
            .into_iter()
            .find(|w| has(w))
            .unwrap_or("Failed");
        return TransferStatus::Failed(why.to_owned());
    }
    if has("InProgress") {
        TransferStatus::InProgress
    } else {
        TransferStatus::Waiting
    }
}

fn parse_transfer(v: &Value) -> Option<Transfer> {
    Some(Transfer {
        id: s(v, "id").filter(|i| !i.is_empty())?,
        username: s(v, "username")?,
        filename: s(v, "filename")?,
        size: u(v, "size").unwrap_or(0),
        bytes: u(v, "bytesTransferred").unwrap_or(0),
        status: parse_status(&s(v, "state").unwrap_or_default()),
    })
}

/// A user's transfers, from either shape slskd uses: `{username, directories:[{files:[..]}]}`
/// or the list of those for every user.
pub fn parse_downloads(v: &Value) -> Vec<Transfer> {
    fn user(v: &Value, out: &mut Vec<Transfer>) {
        for d in v
            .get("directories")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for f in d
                .get("files")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                out.extend(parse_transfer(f));
            }
        }
    }
    let mut out = Vec::new();
    match v {
        Value::Array(l) => l.iter().for_each(|x| user(x, &mut out)),
        Value::Object(_) => user(v, &mut out),
        _ => {}
    }
    out
}

fn search_id() -> String {
    let b: [u8; 16] = rand::random();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-4{}-a{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    )
}

/// Percent-encodes a user name for a path segment.
fn seg(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl<T: HttpTransport> SlskdClient<T> {
    pub fn new(t: T, base: Url, key: &str) -> Self {
        SlskdClient {
            h: ArrHttp {
                t,
                base,
                key: key.to_owned(),
                api: "v0",
            },
        }
    }

    pub fn transport(&self) -> &T {
        &self.h.t
    }

    async fn do_status(&self) -> Result<SlskdStatus, ArrError> {
        let server = self.h.get("/server", &[]).await?;
        if !server.is_object() {
            return Err(ArrError::NotFound);
        }
        // `/application/version` is a bare JSON string; an older slskd may not have it.
        let version = match self.h.get("/application/version", &[]).await {
            Ok(Value::String(v)) => v,
            _ => String::new(),
        };
        let flag = |k: &str| server.get(k).and_then(Value::as_bool).unwrap_or(false);
        Ok(SlskdStatus {
            version,
            connected: flag("isConnected"),
            logged_in: flag("isLoggedIn"),
            username: s(&server, "username").filter(|n| !n.is_empty()),
        })
    }

    async fn do_search(&self, text: &str) -> Result<Vec<PeerResponse>, ArrError> {
        let id = search_id();
        let body = json!({
            "id": id,
            "searchText": text,
            "searchTimeout": SEARCH_MS,
            "filterResponses": true,
            "minimumResponseFileCount": 1,
        });
        let started = self
            .h
            .call(Method::Post, "/searches", &[], Some(&body))
            .await;
        let out = self.finish_search(&id, started).await;
        // Searches pile up in slskd's database: ours is removed whatever happened.
        let _ = self
            .h
            .call(Method::Delete, &format!("/searches/{id}"), &[], None)
            .await;
        out
    }

    async fn finish_search(
        &self,
        id: &str,
        started: Result<Value, ArrError>,
    ) -> Result<Vec<PeerResponse>, ArrError> {
        match started {
            Ok(_) => {}
            // 429: another search runs, which is not ours: nothing to read back.
            Err(e @ ArrError::Http(429, _)) => return Err(e),
            // Anything else may be a POST that outlived the transport timeout: look for it.
            Err(e) => {
                if self.h.get(&format!("/searches/{id}"), &[]).await.is_err() {
                    return Err(e);
                }
            }
        }
        for round in 0..20 {
            let st = self.h.get(&format!("/searches/{id}"), &[]).await?;
            if st.get("isComplete").and_then(Value::as_bool) == Some(true) {
                let v = self
                    .h
                    .get(&format!("/searches/{id}/responses"), &[])
                    .await?;
                return parse_responses(&v);
            }
            if round < 19 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
        // slskd answered every poll but never marked the search complete: whatever peers have
        // answered by now is still a result. Throwing it away cost the wish a long backoff.
        let v = self
            .h
            .get(&format!("/searches/{id}/responses"), &[])
            .await?;
        parse_responses(&v)
    }

    async fn do_enqueue(&self, user: &str, files: &[(String, u64)]) -> Result<Enqueued, ArrError> {
        let body = Value::Array(
            files
                .iter()
                .map(|(f, n)| json!({"filename": f, "size": n}))
                .collect(),
        );
        let v = self
            .h
            .call(
                Method::Post,
                &format!("/transfers/downloads/{}", seg(user)),
                &[],
                Some(&body),
            )
            .await?;
        let enqueued = v
            .get("enqueued")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(parse_transfer).collect())
            .unwrap_or_default();
        let failed = v
            .get("failed")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        Ok(Enqueued { enqueued, failed })
    }
}

impl<T: HttpTransport + 'static> SlskdApi for SlskdClient<T> {
    fn status(&self) -> Fut<'_, SlskdStatus> {
        Box::pin(self.do_status())
    }
    fn search(&self, text: &str) -> Fut<'_, Vec<PeerResponse>> {
        let text = text.to_owned();
        Box::pin(async move { self.do_search(&text).await })
    }
    fn enqueue(&self, username: &str, files: &[(String, u64)]) -> Fut<'_, Enqueued> {
        let (user, files) = (username.to_owned(), files.to_vec());
        Box::pin(async move { self.do_enqueue(&user, &files).await })
    }
    fn downloads(&self, username: &str) -> Fut<'_, Vec<Transfer>> {
        let user = username.to_owned();
        Box::pin(async move {
            match self
                .h
                .get(&format!("/transfers/downloads/{}", seg(&user)), &[])
                .await
            {
                Ok(v) => Ok(parse_downloads(&v)),
                Err(ArrError::NotFound) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        })
    }
    fn cancel(&self, username: &str, id: &str) -> Fut<'_, ()> {
        let path = format!("/transfers/downloads/{}/{}", seg(username), seg(id));
        Box::pin(async move {
            match self
                .h
                .call(Method::Delete, &path, &[("remove", "true")], None)
                .await
            {
                Ok(_) | Err(ArrError::NotFound) => Ok(()),
                Err(e) => Err(e),
            }
        })
    }
}
