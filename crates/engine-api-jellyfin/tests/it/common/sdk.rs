//! Fields the official Jellyfin Kotlin SDK (Findroid, Jellyfin for Android TV ...) REQUIRES in an
//! answer: a Kotlin property without `?` and without a default fails the whole parse when the key is
//! missing ("Unknown error" at sign-in). Source of the lists: `jellyfin-sdk-kotlin`,
//! `jellyfin-model/src/commonMain/kotlin-generated/org/jellyfin/sdk/model/api/<Name>.kt`
//! (properties of the `public data class` that have no `?` and no `= default`).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use serde_json::Value;

pub const USER_DTO: &[&str] = &["Id"];
pub const USER_CONFIGURATION: &[&str] = &[
    "PlayDefaultAudioTrack",
    "DisplayMissingEpisodes",
    "GroupedFolders",
    "SubtitleMode",
    "DisplayCollectionsView",
    "EnableLocalPassword",
    "OrderedViews",
    "LatestItemsExcludes",
    "MyMediaExcludes",
    "HidePlayedInLatest",
    "RememberAudioSelections",
    "RememberSubtitleSelections",
    "EnableNextEpisodeAutoPlay",
];
pub const USER_POLICY: &[&str] = &[
    "IsAdministrator",
    "IsHidden",
    "IsDisabled",
    "EnableUserPreferenceAccess",
    "EnableRemoteControlOfOtherUsers",
    "EnableSharedDeviceControl",
    "EnableRemoteAccess",
    "EnableLiveTvManagement",
    "EnableLiveTvAccess",
    "EnableMediaPlayback",
    "EnableAudioPlaybackTranscoding",
    "EnableVideoPlaybackTranscoding",
    "EnablePlaybackRemuxing",
    "ForceRemoteSourceTranscoding",
    "EnableContentDeletion",
    "EnableContentDownloading",
    "EnableSyncTranscoding",
    "EnableMediaConversion",
    "EnableAllDevices",
    "EnableAllChannels",
    "EnableAllFolders",
    "InvalidLoginAttemptCount",
    "LoginAttemptsBeforeLockout",
    "MaxActiveSessions",
    "EnablePublicSharing",
    "RemoteClientBitrateLimit",
    "AuthenticationProviderId",
    "PasswordResetProviderId",
    "SyncPlayAccess",
];
pub const SESSION_INFO: &[&str] = &[
    "PlayableMediaTypes",
    "UserId",
    "LastActivityDate",
    "LastPlaybackCheckIn",
    "IsActive",
    "SupportsMediaControl",
    "SupportsRemoteControl",
    "HasCustomDeviceName",
    "SupportedCommands",
];
pub const BASE_ITEM: &[&str] = &["Id", "Type"];
pub const QUERY_RESULT: &[&str] = &["Items", "TotalRecordCount", "StartIndex"];
pub const USER_ITEM_DATA: &[&str] = &[
    "PlaybackPositionTicks",
    "PlayCount",
    "IsFavorite",
    "Played",
    "Key",
    "ItemId",
];
pub const MEDIA_SOURCE: &[&str] = &[
    "Protocol",
    "Type",
    "IsRemote",
    "ReadAtNativeFramerate",
    "IgnoreDts",
    "IgnoreIndex",
    "GenPtsInput",
    "SupportsTranscoding",
    "SupportsDirectStream",
    "SupportsDirectPlay",
    "IsInfiniteStream",
    "RequiresOpening",
    "RequiresClosing",
    "RequiresLooping",
    "SupportsProbing",
    "TranscodingSubProtocol",
    "HasSegments",
];
pub const MEDIA_STREAM: &[&str] = &[
    "IsInterlaced",
    "IsDefault",
    "IsForced",
    "IsHearingImpaired",
    "IsOriginal",
    "Type",
    "Index",
    "IsExternal",
    "IsTextSubtitleStream",
    "SupportsExternalStream",
];
pub const CHAPTER_INFO: &[&str] = &["StartPositionTicks", "ImageDateModified"];
pub const BASE_ITEM_PERSON: &[&str] = &["Id"];
pub const PLAYBACK_INFO: &[&str] = &["MediaSources"];
pub const SYSTEM_INFO: &[&str] = &[
    "HasPendingRestart",
    "IsShuttingDown",
    "SupportsLibraryMonitor",
    "WebSocketPortNumber",
];
pub const QUICK_CONNECT: &[&str] = &[
    "Authenticated",
    "Secret",
    "Code",
    "DeviceId",
    "DeviceName",
    "AppName",
    "AppVersion",
    "DateAdded",
];
pub const DISPLAY_PREFERENCES: &[&str] = &[
    "RememberIndexing",
    "PrimaryImageHeight",
    "PrimaryImageWidth",
    "ScrollDirection",
    "ShowBackdrop",
    "RememberSorting",
    "SortOrder",
    "ShowSidebar",
];

/// Every `required` key is present in `v` and is not JSON null.
pub fn require(v: &Value, what: &str, required: &[&str]) {
    let o = v
        .as_object()
        .unwrap_or_else(|| panic!("{what}: not an object: {v}"));
    for k in required {
        match o.get(*k) {
            None => panic!("{what}: SDK-required field {k} is missing: {v}"),
            Some(Value::Null) => panic!("{what}: SDK-required field {k} is null"),
            Some(_) => {}
        }
    }
}

/// An item answer: item, its user data, its sources and their streams, chapters and people.
pub fn require_item(v: &Value, what: &str) {
    require(v, what, BASE_ITEM);
    if let Some(d) = v.get("UserData") {
        require(d, &format!("{what}.UserData"), USER_ITEM_DATA);
    }
    for s in v["MediaSources"].as_array().into_iter().flatten() {
        require_source(s, &format!("{what}.MediaSources"));
    }
    for s in v["MediaStreams"].as_array().into_iter().flatten() {
        require(s, &format!("{what}.MediaStreams"), MEDIA_STREAM);
    }
    for c in v["Chapters"].as_array().into_iter().flatten() {
        require(c, &format!("{what}.Chapters"), CHAPTER_INFO);
    }
    for p in v["People"].as_array().into_iter().flatten() {
        require(p, &format!("{what}.People"), BASE_ITEM_PERSON);
    }
}

pub fn require_source(s: &Value, what: &str) {
    require(s, what, MEDIA_SOURCE);
    for m in s["MediaStreams"].as_array().into_iter().flatten() {
        require(m, &format!("{what}.MediaStreams"), MEDIA_STREAM);
    }
}

pub fn require_user(u: &Value, what: &str) {
    require(u, what, USER_DTO);
    require(
        &u["Configuration"],
        &format!("{what}.Configuration"),
        USER_CONFIGURATION,
    );
    require(&u["Policy"], &format!("{what}.Policy"), USER_POLICY);
}

pub fn require_page(v: &Value, what: &str) {
    require(v, what, QUERY_RESULT);
    for i in v["Items"].as_array().into_iter().flatten() {
        require_item(i, &format!("{what}.Items"));
    }
}
