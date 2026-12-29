// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Wire DTOs of the Jellyfin API and of the Swiftly API (`v1`).
//!
//! Rules (ARCHITECTURE.md 2.1, 2.11):
//! * Every DTO is `PascalCase` in both directions; case-insensitive input is the job of the
//!   server adapter, not of these types.
//! * Optional scalars are `Option` with `skip_serializing_if`: absent fields are omitted, never
//!   sent as `null`. Arrays that clients index without `?.` (`MediaSources`, `MediaStreams`,
//!   `Genres`, `People`) are `Option<Vec<_>>` too: the adapter sets `Some(vec![])` when they
//!   were asked for, so the field is `[]` and never missing.
//! * Strict: no lenient decoders, no localisation. Unknown enum values are errors.
//! * Only `serde` and `serde_json` (plus `ts-rs` behind the feature `ts`). [`Id`] only parses
//!   and displays ids; fresh ids are made by `engine-db`.

mod enums;
mod id;
mod ticks;

pub mod auth;
pub mod item;
pub mod livetv;
pub mod media;
pub mod playstate;
pub mod session;
pub mod system;
pub mod time;
pub mod v1;

pub use enums::{
    BaseItemKind, CollectionType, ImageType, ItemFields, ItemFilter, LocationType, MediaProtocol,
    MediaSourceType, MediaStreamType, MediaType, PlayMethod, PlaybackErrorCode, SortOrder,
    SubtitleDeliveryMethod, VideoRangeType,
};
pub use id::{Id, ParseIdError};
pub use ticks::Ticks;

/// The Jellyfin version the wire format follows (`PublicSystemInfo.Version`).
pub const JELLYFIN_COMPAT_LEVEL: &str = "10.11.3";
/// `PublicSystemInfo.ProductName`: clients check for this string.
pub const JELLYFIN_PRODUCT_NAME: &str = "Jellyfin Server";

/// Response header every answer of both APIs carries (`X-Swiftly-Engine: 1.0`): the one-round-trip
/// way for an app to tell a Swiftly engine from a Jellyfin server (CLIENT-CONTRACT.md section 12).
/// The value is the Swiftly API version (`apiVersion` of `GET /swiftly/v1/system`).
pub const SWIFTLY_MARKER_HEADER: &str = "x-swiftly-engine";
pub const SWIFTLY_MARKER_VALUE: &str = "1.0";
