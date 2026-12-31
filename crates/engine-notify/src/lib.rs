//! Notifications (HOOK-1): admin-managed targets (a webhook)
//! that hear about events of the engine. The engine feeds the worker from the live hub; the
//! worker batches, renders one message per target kind and delivers in the background with
//! retry and backoff. A target address is a secret: sealed at rest, masked in the API, never
//! logged. Delivery never blocks a request.

pub mod envelope;
mod guard;
mod message;
mod notices;
mod relay;
mod send;
mod service;
mod words;
mod worker;

pub use guard::{check_target_url, mask_url};
pub use message::{AddedWhat, Msg, Notice, PlayExtra, ServerFacts, render_webhook, rfc3339};
pub use notices::{
    Batch, MusicBrief, NewDevice, NoticeAbout, NoticeFacts, Notices, NoticesConfig, TEST_EVERY,
    hash_token,
};
pub use relay::{
    DEFAULT_RELAY_URL, Gate, Relay, RelayConfig, RelayState, RelayTiming, check_relay_url,
    engine_id, proof_of_work, sign_request,
};
pub use send::{Outcome, client as http_client, post_json};
pub use service::{
    Listener, Notify, NotifyConfig, TargetInput, TargetPatch, TargetView, TestResult,
};
pub use words::{Lang, Words, words};
pub use worker::{
    IssueBrief, ItemBrief, Lookup, RequestBrief, RequestExtra, Schedule, group_added,
};

/// An in-memory repo (tests, and the API tests of other crates).
pub mod memory;
