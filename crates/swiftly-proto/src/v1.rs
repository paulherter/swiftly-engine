// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Wire DTOs of the Swiftly API (`/swiftly/v1`, ARCHITECTURE.md 2.7a).
//!
//! Rules: camelCase fields, snake_case enum values, ids as 32 hex digits, times and durations in
//! milliseconds. Absent optional fields are omitted. Cursors are opaque strings: a client stores
//! and returns them and never reads them.

use serde::{Deserialize, Serialize};

pub mod books;
pub mod music;
pub mod play;

pub use crate::id::Id;
pub use crate::ticks::Ticks;

/// Every error body: `{code, message, requestId}`. `code` is a stable snake_case word. `number` (`E512`) is what a person
/// looks up: one per cause, listed in `docs/error-codes.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// `false`: the website has no page for this number, so it is shown without a link. Absent = there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_page: Option<bool>,
}

/// One start-check or runtime problem, with a plain fix line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    /// Stable id like `ZC-02`.
    pub id: String,
    pub severity: Severity,
    pub message: String,
    pub fix: String,
}

/// What anyone may see of a problem: its id and severity, never paths or error text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PublicProblem {
    pub id: String,
    pub severity: Severity,
}

impl From<&Problem> for PublicProblem {
    fn from(p: &Problem) -> Self {
        PublicProblem {
            id: p.id.clone(),
            severity: p.severity,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Information only: never makes the server `Degraded`.
    Info,
    Warning,
    Error,
    /// A value this client does not know yet (a newer server).
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
    Broken,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub status: HealthStatus,
    pub problems: Vec<PublicProblem>,
}

/// `GET /system/health` (admin): the full problems with their fix lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AdminHealth {
    pub status: HealthStatus,
    pub problems: Vec<Problem>,
    /// One line about the metadata job, like `tmdb: off, pending: 12`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<String>,
    /// The traffic lights of the health page: database, disk, backup, jobs, watchdog, caches,
    /// outside connections (SEC-83, SEC-84).
    #[serde(default)]
    pub lights: Vec<Light>,
}

/// One line of the admin health page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Light {
    pub id: String,
    pub status: HealthStatus,
    /// One plain line: what is measured and the value.
    pub line: String,
    /// Which sentence the line is (`backup_ok`, `disk_free`, ...): clients word it themselves from
    /// `args`; `line` stays the English fallback for lights without a code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub args: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct System {
    pub name: String,
    pub server_id: Id,
    pub version: String,
    /// Always `"swiftly-engine"`: lets a client tell this server from a Jellyfin one.
    pub product: String,
    pub api_version: String,
    /// Optional capabilities a client may rely on (see `engine_api_swiftly::features`).
    pub features: Vec<String>,
    /// No admin exists yet: `POST /setup` is open (LOCAL only).
    pub setup_required: bool,
    /// The first admin exists but the setup wizard was not finished: the browser resumes at step 2.
    #[serde(default)]
    pub setup_pending: bool,
    /// Requests ("Anfragen") are on: a Seerr is connected and the admin did not switch them off.
    /// When false an app hides every request tab, button, menu entry and search hit.
    #[serde(default)]
    pub requests_enabled: bool,
    /// Who answers requests: `"builtin"` (Swiftly Wish, the shapes of section 13), `"seerr"` (a
    /// proxied Seerr, its own shapes) or `"off"` (the same moment `requestsEnabled` is false).
    #[serde(default = "requests_source_off")]
    pub requests_source: String,
    pub started_at: i64,
    pub status: HealthStatus,
    pub problems: Vec<PublicProblem>,
}

fn requests_source_off() -> String {
    "off".into()
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub username: String,
    #[serde(default)]
    pub password: Option<crate::auth::RedactedString>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    pub token: crate::auth::RedactedString,
    pub user: User,
    pub server_id: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: Id,
    pub name: String,
    // Whether THIS sign-in may administer: the role and a password. False after a PIN sign-in.
    pub is_admin: bool,
    /// May keep a file (`GET /items/{id}/download`).
    #[serde(default)]
    pub can_download: bool,
}

/// One account on the login screen (`GET /auth/users`, LOCAL only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PublicUser {
    pub id: Id,
    pub name: String,
    pub has_password: bool,
    pub has_pin: bool,
    /// Whether the account has a picture to ask for.
    #[serde(default)]
    pub has_avatar: bool,
}

/// `GET /me`: the signed-in account and the device behind the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub user: User,
    pub device_id: String,
    pub device_name: String,
    /// Highest official rating the account may see; `None` = no limit.
    pub parental_rating: Option<String>,
}

/// `POST /auth/quick-connect`: who asks. Every field is optional; the body may be empty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QuickConnectRequest {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
}

/// The answer to initiate: `code` and `qr` go on screen, `secret` stays on the requesting device.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QuickConnectStart {
    pub code: String,
    pub secret: crate::auth::RedactedString,
    /// Unix milliseconds; the code dies then (5 minutes after initiate).
    pub expires_at: i64,
    /// `swiftly://quickconnect?server=<origin>&code=<code>` for the Player's scanner.
    pub qr: String,
}

/// `POST /auth/quick-connect/poll`: the long poll. 200 with a `LoginResponse` once approved,
/// 204 when the wait ended without an answer (ask again), 404 for an unknown or dead code.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct QuickConnectPoll {
    pub secret: crate::auth::RedactedString,
}

/// `GET /auth/quick-connect/{code}`: what the approving device shows before it decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QuickConnectInfo {
    pub code: String,
    pub client: String,
    pub device_name: String,
    pub client_version: String,
    pub approved: bool,
    pub expires_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub username: String,
    pub password: crate::auth::RedactedString,
    // The device that does the setup, as in `LoginRequest`: the setup signs it in.
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
    Videos,
    /// Photos and home videos.
    Photos,
    Mixed,
    /// E-books and audiobooks.
    Books,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub id: Id,
    pub name: String,
    pub kind: LibraryKind,
    /// `idle`, `scanning`, `done`, `failed` or `offline`.
    pub scan_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scan_at: Option<i64>,
    pub rev: u64,
    /// Files handled so far while scanning, when the total is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_done: Option<u64>,
    /// Files found in this scan, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_total: Option<u64>,
    /// Files the last full scan saw and did not read, per class (absent when none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadFiles>,
    /// The same as one sentence, e.g. "12 Dateien nicht gelesen: 8 × .iso (Disc-Abbild, kommt später)".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_text: Option<String>,
}

/// A class of files a scan left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UnreadFiles {
    /// Extension without the dot, lower case.
    pub ext: String,
    pub count: u64,
    /// `disc_image`, `strm` or `disc_part`.
    pub reason: String,
    /// Why, in one short sentence.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LibraryList {
    pub libraries: Vec<Library>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Movie,
    Video,
    Series,
    Season,
    Episode,
    Collection,
    Artist,
    Album,
    Track,
    Photo,
    PhotoAlbum,
    Book,
    AudioBook,
    #[serde(other)]
    Unknown,
}

/// `GET /items/{id}/photo`: what the scan read from the header of a photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PhotoInfo {
    pub id: Id,
    pub title: String,
    /// The album (folder) the photo lies in; none at the library root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<Id>,
    /// Date taken, Unix ms (the camera clock read as UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_make: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_model: Option<String>,
    /// EXIF orientation 1..=8 (6 = rotate 90 degrees clockwise to show upright).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Exposure time in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure_time: Option<f64>,
    /// Focal length in millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<f64>,
    /// F-number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aperture: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso: Option<u32>,
    /// Where the photo was taken, degrees (south and west negative). Both or neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MediaFile {
    pub id: Id,
    pub name: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// The entry this file belongs to when it is not the one asked for: a version of the film in a
    /// folder of its own. Matching it again names this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Id>,
    /// Whole-file bitrate in bits per second (probed). Only the detail call fills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    /// The version name of a file that shares its title with others (`1080p`, `Director's Cut`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_label: Option<String>,
    /// Video, audio and subtitle streams of this file, in `index` order (probed streams first,
    /// then subtitle files next to the video). Only the detail call fills it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streams: Vec<Stream>,
    /// "Ready for the road": the pre-made mobile copy of this file, when one is finished and
    /// served. Absent = none (the original plays as it is). Only the detail call fills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimized: Option<OptimizedInfo>,
}

/// A finished pre-made copy of one file for slow lines (a fixed-GOP HLS ladder), made ahead of
/// time at night; it needs no live conversion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OptimizedInfo {
    /// Heights of the levels, best first (`[1080, 720]`).
    pub levels: Vec<u32>,
    /// When the copy was finished, Unix milliseconds.
    pub ready_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    #[serde(other)]
    Unknown,
}

/// One stream of a file, what a detail page shows (the values equal Jellyfin's `MediaStreams`).
/// `index` is global over all stream kinds of the file and is what the playback calls take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    pub index: u32,
    pub kind: StreamKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// ISO language code as stored (`eng`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The stream's own title tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A ready line like `English - EAC3 - 5.1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    /// A subtitle file next to the video.
    pub is_external: bool,
    pub is_hearing_impaired: bool,
    /// Subtitles only: text (not a picture format).
    pub is_text: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    /// Bits per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    /// Video: `SDR`, `HDR10`, `HDR10Plus`, `HLG`, `DOVI`, `DOVIWithHDR10` ... (Jellyfin's `VideoRangeType`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_profile: Option<u32>,
    /// Audio: channel count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    /// Audio: `stereo`, `5.1`, `7.1` ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// Video: ffprobe's `color_transfer` (`smpte2084`, `arib-std-b67`, `bt709` ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    /// Video: ffprobe's `color_primaries` (`bt2020`, `bt709` ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_primaries: Option<String>,
}

// `MediaFile` is `Eq`; the floats here are probed values, never NaN.
impl Eq for Stream {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UserData {
    pub played: bool,
    pub play_count: u32,
    pub position_ms: i64,
    // The version (`files[].id`) the place belongs to, only when its length is not the title's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_file_id: Option<Id>,
    pub is_favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_played_at: Option<i64>,
    /// Containers only: children not played yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplayed_count: Option<u32>,
    /// What this person gave the title, 0 to 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
}

/// `PATCH /user-data/{itemId}`: only the named fields change. `played` on a series or season
/// marks every episode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserDataPatch {
    #[serde(default)]
    pub played: Option<bool>,
    #[serde(default)]
    pub is_favorite: Option<bool>,
    #[serde(default)]
    pub position_ms: Option<i64>,
    /// `true`: the series of this title does not come as the next episode until the person watches
    /// more of it.
    #[serde(default)]
    pub dismissed: bool,
    /// What the person gives the title, 0 to 10; `null` takes it back.
    #[serde(
        default,
        deserialize_with = "named",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
    pub rating: Option<Option<f64>>,
}

/// A field that was named, also as `null`.
fn named<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<f64>>, D::Error> {
    Option::<f64>::deserialize(d).map(Some)
}

/// New items of one library for the home screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LatestRow {
    pub library_id: Id,
    pub name: String,
    pub items: Vec<Item>,
}

/// `GET /items/{id}/next`: where a series goes on, or what follows an episode that is playing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NextEpisode {
    /// Absent when nothing follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<Item>,
    /// Only for a series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<NextMode>,
    /// Only for a series: every episode of the season `episode` stands in, in order. Absent when
    /// there are more than 200; `GET /items?parentId=` has them page by page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub season: Vec<Item>,
}

/// Why a series goes on with this episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum NextMode {
    Start,
    Resume,
    Next,
}

/// `GET /home`: continue watching, next up and the latest items per library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Home {
    pub continue_watching: Vec<Item>,
    pub next_up: Vec<Item>,
    pub latest: Vec<LatestRow>,
    /// A swipeable row of titles to request, on top of the home. Present only while the built-in
    /// requests are on, the user may request and the admin's switch allows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discover: Option<DiscoverHome>,
    /// What the user can do with requests; present while the built-in requests are on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests: Option<RequestsHome>,
    /// The series of every episode in `continueWatching` and `nextUp`, by the id of the episode: its
    /// name and pictures, so a client need not ask for the season and the series of each one.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub series: std::collections::BTreeMap<String, HomeSeries>,
    /// Titles of the library like one the person watched lately ("Because you watched ..."). Only
    /// when there are enough of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub because: Option<HomeBecause>,
}

/// A row of the home with its reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomeBecause {
    /// The film or series that was watched.
    pub id: Id,
    pub title: String,
    pub items: Vec<Item>,
}

/// The series an episode of the home belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomeSeries {
    pub id: Id,
    pub title: String,
    pub rev: u64,
    /// As on `Item`.
    #[serde(default)]
    pub images: std::collections::BTreeMap<String, ImageRef>,
}

/// `GET|PUT /me/home-layout`: the person's own order of the home rows. Empty `sections` means the
/// default order. A row the list does not name shows after the named ones, in its default place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomeLayout {
    pub sections: Vec<HomeSection>,
}

/// One home row: the client's name for it (`continue`, `nextUp`, `latest:<library id>`, ...) and
/// whether the person hid it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomeSection {
    pub id: String,
    #[serde(default)]
    pub hidden: bool,
}

/// The discover rows in the order the admin set. Only the first row that has titles comes with
/// `items`; load the others from `GET /discover/rows/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiscoverHome {
    pub enabled: bool,
    pub rows: Vec<DiscoverRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiscoverRow {
    /// Name of the row in `GET /discover/rows/{id}`.
    pub id: String,
    /// Always set: a custom row's own title, else a readable default in the client's language
    /// (`Accept-Language`, German without one) for apps that do not know `titleKey` yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Default rows only: a stable key the apps translate themselves (preferred over `title`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_key: Option<String>,
    /// trending, popular, upcoming, genre, studio, network, keyword, language,
    /// recentlyRequested, recentlyAdded, newAlbums or topArtists (the last two are music rows; only for people who may request music).
    pub kind: String,
    /// `movie` or `tv` where the row is limited to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<DiscoverItem>>,
    /// `GET /discover/rows/{id}` only: the `page` where the row goes on, absent at its end. Take this
    /// number, do not count: one answer may hold several pages, and one may have no titles and go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_page: Option<u32>,
    /// `GET /discover/rows/{id}` only: send it along with `nextPage`, so that all pages belong to the
    /// same state of the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<i64>,
}

/// How a tile is marked; one rule on the server, the apps only draw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum DiscoverStatus {
    None,
    Requested,
    Pending,
    Available,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiscoverItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
    /// Music tiles: the MusicBrainz id (album or artist) to send to `POST /music/requests`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
    /// Music tiles: the artist's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// Music tiles: the engine's own cover route (`/swiftly/v1/music/cover/...`); 204 means no cover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    /// `movie` or `tv`; `album` or `artist` on a music tile.
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    /// `yyyy-mm-dd`: movie release date, show first air date, album release date. May lie in the
    /// future (a client writes "kommt am 16. Dez." when it is after today).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    /// A TMDB poster path; load it from `GET /discover/poster?path=`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    /// A TMDB backdrop path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    /// The library's own picture, for titles that are in the library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
    pub status: DiscoverStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_library_item_id: Option<String>,
    /// The request behind `status`, only for who may open it (`GET /requests/{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// What was asked for (`status`) is not out yet; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_out: Option<NotOut>,
    /// `true` = on the viewer's watchlist; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_watchlist: Option<bool>,
}

/// Something that is requested and not out yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NotOut {
    /// `yyyy-mm-dd`; `null` while nobody knows the day.
    pub on: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RequestsHome {
    pub can_request: bool,
    /// The user's own requests that wait for an answer.
    pub pending: u32,
    /// For people who manage requests: how many requests of everybody wait for an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_all: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: Id,
    pub library_id: Id,
    pub kind: ItemKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Id>,
    pub title: String,
    pub sort_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub community_rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<u32>,
    /// The last number of a file that holds several episodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_number_end: Option<u32>,
    pub added_at: i64,
    pub modified_at: i64,
    pub rev: u64,
    pub files: Vec<MediaFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data: Option<UserData>,
    /// The primary picture (poster or cover); load it from `GET /images/{id}/primary?tag=`.
    /// Absent when the item has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
    /// Every own picture by kind (`primary`, `backdrop`, `logo`, `thumb`, `banner`, `art`,
    /// `disc`); the first of each kind.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub images: std::collections::BTreeMap<String, ImageRef>,
    /// The collections (box sets) this title belongs to, A to Z. Only the detail call fills it;
    /// absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<CollectionRef>,
    /// Genre names. Only the detail call fills it; absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    /// Studio names with their stable ids (the ids equal the Jellyfin route's `Studios[].Id`).
    /// Only the detail call fills it; absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub studios: Vec<StudioRef>,
    /// Fields an administrator edited by hand (`title`, `sort_title`, `overview`, `year`,
    /// `genres`, `community_rating`, ...); refreshes leave them alone. Only the detail call
    /// fills it, and only for administrators.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locked_fields: Vec<String>,
    /// First air or release date, unix ms (Jellyfin `PremiereDate`). The detail call sends it
    /// for every kind; lists send it for photos only (the date taken, EXIF or file date).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premiere_at: Option<i64>,
    /// `Tmdb`, `Imdb`, `Tvdb`, `MusicBrainz` → id, the same keys as Jellyfin `ProviderIds`. Detail only.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub provider_ids: std::collections::BTreeMap<String, String>,
    /// Detail only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taglines: Vec<String>,
    /// Containers (series, season, album ...): direct children. Detail only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_count: Option<u32>,
    /// Containers: all playable items below (a series' episodes). Detail only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recursive_item_count: Option<u32>,
    /// Local trailers next to the item (Jellyfin `LocalTrailerCount`). Detail only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_trailer_count: Option<u32>,
    /// Trailers on the net (YouTube links), the server's language first, then English. Offer them
    /// after the local ones (`GET /items/{id}/extras`). Detail only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_trailers: Vec<RemoteTrailer>,
    /// Jellyfin `LocationType`; the engine only lists items that exist on disk, so `FileSystem`.
    /// Detail only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_type: Option<String>,
}

/// A trailer on the net. The app opens the link; the server never fetches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemoteTrailer {
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// ISO 639-1 (`de`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// A studio of a title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StudioRef {
    pub id: Id,
    pub name: String,
}

/// `GET /items/latest`: the newest additions, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LatestPage {
    pub items: Vec<Item>,
}

/// A collection (box set) a title belongs to. Open it with `GET /items?collection={id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CollectionRef {
    pub id: Id,
    pub title: String,
}

/// One picture of an item. The tag changes whenever the picture does, so a URL that carries it
/// can be cached forever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ImageRef {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blurhash: Option<String>,
    /// Dominant colour as `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Cast or crew entry of a title. The portrait is `/items/{id}/images/primary` with the person id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: Id,
    pub name: String,
    /// `actor`, `guest` (one episode), `director`, `writer`, `producer`, `artist`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Set when a portrait exists (use it as the picture's cache tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_tag: Option<String>,
}

/// `GET /items/{id}/people`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PeoplePage {
    pub people: Vec<Person>,
}

/// `GET /persons/{id}`: one person with the visible titles they are credited on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PersonDetail {
    pub id: Id,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birth_date: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_tag: Option<String>,
    /// TMDB's number of the person, when it is known (`GET /discover/person/{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
    pub credits: Vec<Item>,
}

/// What an extra is (`GET /items/{id}/extras`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    Trailer,
    BehindTheScenes,
    DeletedScene,
    Featurette,
    Interview,
    Scene,
    Short,
    Clip,
    Other,
    #[serde(other)]
    Unknown,
}

/// A trailer, featurette or other extra of a movie or series. `id` plays through the normal
/// playback routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Extra {
    pub id: Id,
    pub kind: ExtraKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
}

/// The extras of one item, trailers first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ExtraList {
    pub items: Vec<Extra>,
}

/// One entry of the A-Z strip: a letter ("#" for digits and symbols) and the position of its first title in the
/// list `GET /items` pages through (sort title order).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LetterEntry {
    pub letter: String,
    /// Offset of the first title with this letter (the `o<n>` cursor of `GET /items`).
    pub first: u64,
}

/// `GET /items/letters`: the A-Z strip of a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LetterIndex {
    /// Whether the list is worth a strip (the Player's rule: enough titles, at least two letters).
    pub shown: bool,
    pub total: u64,
    pub entries: Vec<LetterEntry>,
}

/// One genre of a film or series library and how many titles carry it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct GenreCount {
    pub name: String,
    pub count: u64,
}

/// `GET /genres`: the genres of a library's films or series, A to Z.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct GenreList {
    pub genres: Vec<GenreCount>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ItemPage {
    pub items: Vec<Item>,
    /// Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
// Payload types are fixed by the contract; boxing would change them.
#[allow(clippy::large_enum_variant)]
pub enum Change {
    Item {
        item: Item,
    },
    ItemRemoved {
        id: Id,
        library_id: Id,
    },
    UserData {
        item_id: Id,
        data: UserData,
    },
    Library {
        library: Library,
    },
    LibraryRemoved {
        id: Id,
    },
    /// A change kind this client does not know yet: skip it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SyncPage {
    pub changes: Vec<Change>,
    pub cursor: String,
    pub has_more: bool,
}

/// `POST /admin/items/{id}/identify/search`: look for the right title. Both fields default to
/// the item's own title and year.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdentifySearchRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
}

/// One title the provider offers for a wrong match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdentifyCandidate {
    /// `tmdb`.
    pub provider: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// Albums only: `album`, `ep`, `single` or `other`. Albums come sorted in that order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdentifyCandidates {
    pub candidates: Vec<IdentifyCandidate>,
}

/// `POST /admin/items/{id}/identify`: match the item to this candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdentifyRequest {
    /// Defaults to `tmdb`.
    #[serde(default)]
    pub provider: Option<String>,
    pub id: String,
}

/// `PATCH /admin/items/{id}`: change fields by hand. Every field that is sent is written and
/// locked against later refreshes; fields left out stay as they are.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ItemEditRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub sort_title: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub genres: Option<Vec<String>>,
    /// 0 to 10.
    #[serde(default)]
    pub community_rating: Option<f64>,
    /// The studios in the order to show them.
    #[serde(default)]
    pub studios: Option<Vec<String>>,
    /// Free tags (they also feed the parental tag rules).
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Official (age) rating, such as `FSK 12`; empty clears it.
    #[serde(default)]
    pub official_rating: Option<String>,
    /// The whole cast and crew in the order to show them: add, remove, reorder.
    #[serde(default)]
    pub people: Option<Vec<EditPersonLine>>,
    /// The fields that stay as they are on a refresh (`title`, `sort_title`, `overview`, `year`,
    /// `genres`, `studios`, `people`, `tags`, `community_rating`, ...): exactly this list, plus
    /// every field this call writes. Left out: the fields this call writes are locked and the
    /// others keep their state.
    #[serde(default)]
    pub locked_fields: Option<Vec<String>>,
    /// Album: the artist it is filed under, by name (an existing artist of the library or a new
    /// one). Locked as `album_artist`; the files are never touched.
    #[serde(default)]
    pub album_artist: Option<String>,
    /// Track: the disc (1 to 99).
    #[serde(default)]
    pub disc: Option<u32>,
    /// Track: the number on the disc.
    #[serde(default)]
    pub track_number: Option<u32>,
    /// Track: the artist of the track; empty gives back what the file says.
    #[serde(default)]
    pub track_artist: Option<String>,
    /// Album: edits of its tracks, written together with the album in ONE transaction (all or
    /// nothing).
    #[serde(default)]
    pub tracks: Option<Vec<TrackEditRequest>>,
}

/// Names to add to and take away from a list (genres, studios, tags) of every chosen episode.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListChangeRequest {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

/// `PATCH /admin/items/{id}/episodes` on a season or series: the same change for several of its
/// episodes in ONE transaction (all or nothing). Only the fields that are sent change; they are
/// locked like a single edit.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EpisodeBatchRequest {
    /// The episodes (1 to 1000), each below this season or series.
    pub ids: Vec<Id>,
    #[serde(default)]
    pub genres: Option<ListChangeRequest>,
    #[serde(default)]
    pub studios: Option<ListChangeRequest>,
    #[serde(default)]
    pub tags: Option<ListChangeRequest>,
    #[serde(default)]
    pub official_rating: Option<String>,
    /// 0 to 10.
    #[serde(default)]
    pub community_rating: Option<f64>,
    /// Fields to lock on every chosen episode; the locks they already have stay.
    #[serde(default)]
    pub lock_fields: Vec<String>,
    /// Fields to open again on every chosen episode.
    #[serde(default)]
    pub unlock_fields: Vec<String>,
}

/// One track of an album save: only the fields that are sent change.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TrackEditRequest {
    pub id: Id,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub disc: Option<u32>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub track_artist: Option<String>,
}

/// One cast or crew line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct EditPersonLine {
    pub name: String,
    /// `actor`, `guest`, `director`, `writer` or `producer`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// `GET /admin/items/{id}/edit`: what the edit sheet lists.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ItemEditState {
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub tags: Vec<String>,
    pub people: Vec<EditPersonLine>,
    pub locked_fields: Vec<String>,
}

/// `POST /admin/items/{id}/refresh`: read this title again (files and metadata).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ItemRefreshRequest {
    /// Also choose the pictures again (pictures picked by hand stay).
    #[serde(default)]
    pub replace_images: bool,
}

/// `GET|PUT /admin/libraries/{id}/options`: the switches of one library. Every default works;
/// nothing has to be set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LibraryOptionsView {
    /// Metadata language such as `de` or `de-DE`; absent: the server's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Country such as `DE`; absent: the server's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// Read `.nfo` files next to the media.
    pub nfo_read: bool,
    /// Write an `.nfo` after a hand edit.
    pub nfo_write: bool,
    pub chapter_images: bool,
    pub trickplay: bool,
    /// Find intros and credits.
    pub intro_detection: bool,
    /// Watch the folders and read changes at once.
    pub watch: bool,
}

/// The `PUT` body: what is sent is changed, the rest stays. An empty language or country
/// clears it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibraryOptionsPatch {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub nfo_read: Option<bool>,
    #[serde(default)]
    pub nfo_write: Option<bool>,
    #[serde(default)]
    pub chapter_images: Option<bool>,
    #[serde(default)]
    pub trickplay: Option<bool>,
    #[serde(default)]
    pub intro_detection: Option<bool>,
    #[serde(default)]
    pub watch: Option<bool>,
}

/// One picture the provider offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemoteImageOffer {
    /// `primary`, `backdrop` or `logo`.
    pub kind: String,
    /// Send this text back to `POST /admin/items/{id}/remote-images`.
    pub url: String,
    pub thumb_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub votes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemoteImageList {
    pub images: Vec<RemoteImageOffer>,
}

/// `POST /admin/items/{id}/remote-images`: use one of the offered pictures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetRemoteImageRequest {
    pub kind: String,
    pub url: String,
}
