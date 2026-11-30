//! Users and sign-in (02 section 2).

use serde::{Deserialize, Serialize};

use std::fmt;

use crate::id::Id;

/// A string that is a secret (password, access token). `Debug` and `Display` print `***`; the wire form is the
/// plain string. Read it with [`RedactedString::expose`] only where it must be compared, stored or sent.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RedactedString(String);

impl RedactedString {
    /// Wraps a secret.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The real value.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for RedactedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl From<String> for RedactedString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Body of `POST /Users/AuthenticateByName`. Seerr sends `{Username, Pw}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AuthenticateUserByName {
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pw: Option<RedactedString>,
}

/// `AuthenticationResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AuthenticationResult {
    pub user: UserDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_info: Option<SessionInfoDto>,
    pub access_token: RedactedString,
    pub server_id: Id,
}

/// `UserDto`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserDto {
    pub name: String,
    pub server_id: Id,
    pub id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_image_tag: Option<String>,
    pub has_password: bool,
    pub has_configured_password: bool,
    pub has_configured_easy_password: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_login_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<UserConfiguration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<UserPolicy>,
}

/// `UserConfiguration`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_language_preference: Option<String>,
    #[serde(default)]
    pub play_default_audio_track: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_language_preference: Option<String>,
    #[serde(default)]
    pub display_missing_episodes: bool,
    #[serde(default)]
    pub grouped_folders: Vec<Id>,
    /// `Default`, `Always`, `OnlyForced`, `None`, `Smart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_mode: Option<String>,
    #[serde(default)]
    pub display_collections_view: bool,
    #[serde(default)]
    pub enable_local_password: bool,
    #[serde(default)]
    pub ordered_views: Vec<Id>,
    #[serde(default)]
    pub latest_items_excludes: Vec<Id>,
    #[serde(default)]
    pub my_media_excludes: Vec<Id>,
    #[serde(default)]
    pub hide_played_in_latest: bool,
    #[serde(default)]
    pub remember_audio_selections: bool,
    #[serde(default)]
    pub remember_subtitle_selections: bool,
    #[serde(default)]
    pub enable_next_episode_auto_play: bool,
}

/// `UserPolicy`. Seerr needs `IsAdministrator` for the first admin sign-in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserPolicy {
    pub is_administrator: bool,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub is_disabled: bool,
    #[serde(default)]
    pub enable_all_folders: bool,
    #[serde(default)]
    pub enabled_folders: Vec<Id>,
    #[serde(default)]
    pub enable_all_devices: bool,
    #[serde(default)]
    pub enable_media_playback: bool,
    #[serde(default)]
    pub enable_audio_playback_transcoding: bool,
    #[serde(default)]
    pub enable_video_playback_transcoding: bool,
    #[serde(default)]
    pub enable_playback_remuxing: bool,
    #[serde(default)]
    pub enable_content_downloading: bool,
    #[serde(default)]
    pub enable_remote_access: bool,
    #[serde(default)]
    pub enable_live_tv_access: bool,
    #[serde(default)]
    pub enable_live_tv_management: bool,
    #[serde(default)]
    pub enable_content_deletion: bool,
    #[serde(default)]
    pub enable_user_preference_access: bool,
    #[serde(default)]
    pub login_attempts_before_lockout: i32,
    #[serde(default)]
    pub max_active_sessions: i32,
    #[serde(default)]
    pub remote_client_bitrate_limit: i32,
    pub authentication_provider_id: String,
    pub password_reset_provider_id: String,
    /// `CreateAndJoinGroups`, `JoinGroups`, `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_play_access: Option<String>,
}

/// `SessionInfoDto` (the fields clients read from the sign-in answer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SessionInfoDto {
    pub id: String,
    pub user_id: Id,
    pub user_name: String,
    pub client: String,
    pub device_id: String,
    pub device_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_end_point: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_date: Option<String>,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub supports_media_control: bool,
    #[serde(default)]
    pub supports_remote_control: bool,
    pub server_id: Id,
    #[serde(default)]
    pub playable_media_types: Vec<String>,
    #[serde(default)]
    pub supported_commands: Vec<String>,
}
