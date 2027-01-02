//! Authentication building blocks of the engine (SECURITY.md 2.1-2.4): Argon2id passwords,
//! hashed device tokens, the `MediaBrowser` header parser, the in-memory Quick Connect store
//! and the sliding-window rate limits. No HTTP, no clock of its own: callers pass `now` (Unix ms).

pub mod address;
pub mod avatar;
pub mod doubt;
pub mod header;
pub mod invite;
pub mod legacy;
pub mod neighbours;
mod netlink;
pub mod network;
pub mod password;
pub mod provider;
pub mod proxy;
pub mod quickconnect;
pub mod ratelimit;
pub mod token;

pub use address::{LiveOrigin, OverTls, same_host};
pub use doubt::{HomeDoubt, Lost, LostProxies, LostProxy, Spans, Way};
pub use header::{ClientAuth, parse_client_auth, parse_media_browser};
pub use neighbours::{Link, NeighbourWatch, Neighbours, Seen};
pub use network::Network;
pub use password::{
    Gate, MIN_PASSWORD_CHARS, check_new_password, hash_password, init_dummy_hash, needs_rehash,
    try_verify_password, try_verify_password_or_dummy, verify_password, verify_password_or_dummy,
};
pub use provider::LocalProvider;
pub use proxy::{Cidr, ClientAddr, TrustedProxies, is_private};
pub use quickconnect::{QcError, QcLimits, QcPending, QuickConnectStore};
pub use ratelimit::{Limit, RateLimiter};
pub use token::{
    fresh_id, generate_secret, hash_token, issue_device, issue_device_with, lookup_token,
};
