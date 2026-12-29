//! Self-update of the engine inside its one container.
//!
//! - [`disk`]: what is really there and which version may run on it: the one place that decides.
//! - [`go_back`]: the administrator's way back.
//! - [`launcher`]: the image entrypoint that starts the right binary and rolls back a bad one.
//! - [`manifest`]: the signed release manifest (version, minimum image version, sha256 per file).
//! - [`releases`]: reads the GitHub releases list (pure, no network).
//! - [`store`]: the folder `<config>/updates` and its checks.
//! - [`version`]: version order (`0.1.0-alpha.2 < 0.1.0-beta.1 < 0.1.0`).

mod cut;
pub mod disk;
pub mod go_back;
pub mod kept;
pub mod launcher;
pub mod manifest;
#[cfg(all(test, unix))]
mod model;
pub mod releases;
pub mod store;
pub mod version;

pub use manifest::{Manifest, ManifestError, RELEASE_PUBLIC_KEY, release_key};
