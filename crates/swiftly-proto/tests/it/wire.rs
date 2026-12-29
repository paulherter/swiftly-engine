// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Serde round-trip and golden tests of the key wire DTOs.
#![allow(clippy::unwrap_used, clippy::expect_used)] // helpers outside #[test] fns

use std::collections::BTreeMap;

use serde_json::{Value, json};
use swiftly_proto::auth::{
    AuthenticateUserByName, AuthenticationResult, RedactedString, UserDto, UserPolicy,
};
use swiftly_proto::item::{BaseItemDto, ItemsResponse, QueryResult, UserItemDataDto};
use swiftly_proto::media::{MediaSourceInfo, MediaStream, PlaybackInfoResponse};
use swiftly_proto::system::PublicSystemInfo;
use swiftly_proto::{
    BaseItemKind, CollectionType, Id, ItemFields, JELLYFIN_COMPAT_LEVEL, JELLYFIN_PRODUCT_NAME,
    LocationType, MediaProtocol, MediaSourceType, MediaStreamType, MediaType, Ticks,
};

const ID_A: &str = "0192f3a4b5c67d8e9fa0b1c2d3e4f506";
const ID_B: &str = "11111111222233334444555555555555";

fn id(hex: &str) -> Id {
    Id::from_hex(hex).unwrap()
}

fn round_trip<T>(value: &T) -> Value
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_value(value).unwrap();
    let back: T = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(&back, value);
    json
}

#[test]
fn id_parses_every_spelling_and_prints_32_hex() {
    let want = id(ID_A);
    assert_eq!(want.to_string(), ID_A);
    assert_eq!(id("0192F3A4-B5C6-7D8E-9FA0-B1C2D3E4F506"), want);
    assert_eq!(id("{0192f3a4-b5c6-7d8e-9fa0-b1c2d3e4f506}"), want);
    assert!(Id::from_hex("0192f3a4").is_err());
    assert!(Id::from_hex(&format!("{ID_A}00")).is_err());
    assert!(Id::from_hex("zz92f3a4b5c67d8e9fa0b1c2d3e4f506").is_err());
    assert_eq!(serde_json::to_string(&want).unwrap(), format!("\"{ID_A}\""));
    let back: Id = serde_json::from_str("\"0192F3A4-B5C6-7D8E-9FA0-B1C2D3E4F506\"").unwrap();
    assert_eq!(back, want);
}

#[test]
fn ticks_convert() {
    assert_eq!(Ticks::from_secs(1).0, 10_000_000);
    assert_eq!(Ticks::from_ms(1500).as_ms(), 1500);
    assert_eq!(
        serde_json::to_string(&Ticks::from_secs(2)).unwrap(),
        "20000000"
    );
}

#[test]
fn public_system_info_golden() {
    let info = PublicSystemInfo {
        local_address: None,
        server_name: "Swiftly Engine".into(),
        version: JELLYFIN_COMPAT_LEVEL.into(),
        product_name: JELLYFIN_PRODUCT_NAME.into(),
        operating_system: None,
        id: id(ID_A),
        startup_wizard_completed: true,
    };
    let json = round_trip(&info);
    assert_eq!(
        json,
        json!({
            "ServerName": "Swiftly Engine",
            "Version": "10.11.3",
            "ProductName": "Jellyfin Server",
            "Id": ID_A,
            "StartupWizardCompleted": true
        })
    );
    // Absent scalars are omitted, never null.
    assert!(!json.as_object().unwrap().values().any(Value::is_null));
}

fn policy() -> UserPolicy {
    UserPolicy {
        is_administrator: true,
        is_hidden: false,
        is_disabled: false,
        enable_all_folders: true,
        enabled_folders: vec![],
        enable_all_devices: true,
        enable_media_playback: true,
        enable_audio_playback_transcoding: true,
        enable_video_playback_transcoding: true,
        enable_playback_remuxing: true,
        enable_content_downloading: true,
        enable_remote_access: true,
        enable_live_tv_access: false,
        enable_live_tv_management: false,
        enable_content_deletion: false,
        enable_user_preference_access: true,
        enable_remote_control_of_other_users: false,
        enable_shared_device_control: true,
        force_remote_source_transcoding: false,
        enable_sync_transcoding: true,
        enable_media_conversion: true,
        enable_all_channels: true,
        invalid_login_attempt_count: 0,
        enable_public_sharing: true,
        enable_collection_management: false,
        enable_subtitle_management: false,
        enable_lyric_management: false,
        max_parental_rating: None,
        login_attempts_before_lockout: 3,
        max_active_sessions: 0,
        remote_client_bitrate_limit: 0,
        block_unrated_items: vec![],
        enabled_devices: vec![],
        enable_content_deletion_from_folders: vec![],
        blocked_tags: vec![],
        allowed_tags: vec![],
        access_schedules: vec![],
        authentication_provider_id: "Local".into(),
        password_reset_provider_id: "Local".into(),
        sync_play_access: "CreateAndJoinGroups".into(),
    }
}

#[test]
fn authentication_result_golden() {
    let result = AuthenticationResult {
        user: UserDto {
            name: "alice".into(),
            server_id: id(ID_A),
            id: id(ID_B),
            primary_image_tag: None,
            has_password: true,
            has_configured_password: true,
            has_configured_easy_password: false,
            last_login_date: None,
            last_activity_date: None,
            configuration: None,
            policy: Some(policy()),
        },
        session_info: None,
        access_token: RedactedString::new("tok"),
        server_id: id(ID_A),
    };
    let json = round_trip(&result);
    assert_eq!(json["AccessToken"], "tok");
    // SEC-66: the token never shows in Debug output.
    let shown = format!("{result:?} {result:#?}");
    assert!(!shown.contains("tok\""), "{shown}");
    assert!(shown.contains("***"));
    assert_eq!(json["ServerId"], ID_A);
    assert_eq!(json["User"]["Name"], "alice");
    assert_eq!(json["User"]["Id"], ID_B);
    assert_eq!(json["User"]["Policy"]["IsAdministrator"], true);
    assert_eq!(json["User"]["Policy"]["AuthenticationProviderId"], "Local");
    assert!(json.get("SessionInfo").is_none());
}

#[test]
fn authenticate_by_name_reads_the_seerr_body() {
    let body: AuthenticateUserByName =
        serde_json::from_value(json!({"Username": "u", "Pw": "secret"})).unwrap();
    assert_eq!(body.username, "u");
    assert_eq!(body.pw.as_ref().map(RedactedString::expose), Some("secret"));
    // Strict: camelCase keys are not this type's job (the adapter's `ci` layer renames them).
    assert!(serde_json::from_value::<AuthenticateUserByName>(json!({"username": "u"})).is_err());
}

fn episode() -> BaseItemDto {
    BaseItemDto {
        id: id(ID_A),
        name: "Pilot".into(),
        kind: BaseItemKind::Episode,
        album: None,
        album_id: None,
        album_artist: None,
        album_artists: None,
        artists: None,
        artist_items: None,
        album_primary_image_tag: None,
        server_id: Some(id(ID_B)),
        etag: None,
        date_created: Some(swiftly_proto::time::format_unix_ms(1_795_953_600_000)),
        sort_name: None,
        status: None,
        original_title: None,
        premiere_date: None,
        official_rating: None,
        overview: None,
        taglines: None,
        genres: Some(vec![]),
        community_rating: Some(8.5),
        critic_rating: None,
        production_year: Some(2008),
        index_number: Some(1),
        index_number_end: None,
        parent_index_number: Some(1),
        airs_before_season_number: None,
        airs_before_episode_number: None,
        airs_after_season_number: None,
        run_time_ticks: Some(Ticks::from_secs(2700)),
        is_folder: Some(false),
        parent_id: None,
        path: None,
        container: None,
        people: Some(vec![]),
        studios: None,
        child_count: None,
        part_count: None,
        recursive_item_count: None,
        local_trailer_count: None,
        special_feature_count: None,
        series_name: Some("Show".into()),
        series_id: Some(id(ID_B)),
        season_name: None,
        season_id: None,
        has_subtitles: None,
        camera_make: None,
        camera_model: None,
        software: None,
        exposure_time: None,
        focal_length: None,
        aperture: None,
        iso_speed_rating: None,
        latitude: None,
        longitude: None,
        altitude: None,
        width: None,
        height: None,
        is_hd: Some(true),
        media_type: Some(MediaType::Video),
        location_type: Some(LocationType::FileSystem),
        collection_type: None,
        extra_type: None,
        original_language: None,
        can_delete: None,
        can_download: None,
        has_lyrics: None,
        normalization_gain: None,
        image_tags: Some(BTreeMap::from([("Primary".to_owned(), "abc".to_owned())])),
        backdrop_image_tags: Some(vec![]),
        image_blur_hashes: None,
        primary_image_aspect_ratio: None,
        series_primary_image_tag: None,
        parent_backdrop_image_tags: None,
        parent_backdrop_item_id: None,
        parent_thumb_image_tag: None,
        parent_thumb_item_id: None,
        parent_logo_image_tag: None,
        parent_logo_item_id: None,
        parent_primary_image_item_id: None,
        parent_primary_image_tag: None,
        playlist_item_id: None,
        user_data: Some(UserItemDataDto {
            playback_position_ticks: Ticks::from_secs(10),
            play_count: 1,
            is_favorite: false,
            played: true,
            key: "tvdb:series:1:S1E1".into(),
            item_id: id(ID_A),
            likes: None,
            rating: None,
            played_percentage: None,
            unplayed_item_count: None,
            last_played_date: None,
        }),
        provider_ids: Some(BTreeMap::from([("Tmdb".to_owned(), "42".to_owned())])),
        production_locations: None,
        remote_trailers: None,
        media_sources: Some(vec![]),
        media_streams: None,
        trickplay: None,
        chapters: None,
    }
}

#[test]
fn base_item_dto_subset_golden() {
    let json = round_trip(&episode());
    let obj = json.as_object().unwrap();
    assert_eq!(json["Id"], ID_A);
    assert_eq!(json["Type"], "Episode");
    assert_eq!(json["IndexNumber"], 1);
    assert_eq!(json["ParentIndexNumber"], 1);
    assert_eq!(json["RunTimeTicks"], 27_000_000_000_i64);
    assert_eq!(json["IsHD"], true);
    assert_eq!(json["DateCreated"], "2026-11-29T12:00:00.0000000Z");
    assert_eq!(json["MediaType"], "Video");
    assert_eq!(json["LocationType"], "FileSystem");
    assert_eq!(json["ImageTags"], json!({"Primary": "abc"}));
    assert_eq!(json["ProviderIds"], json!({"Tmdb": "42"}));
    assert_eq!(json["UserData"]["Key"], "tvdb:series:1:S1E1");
    assert_eq!(json["UserData"]["PlaybackPositionTicks"], 100_000_000);
    // Requested arrays are [] and never missing.
    assert_eq!(json["MediaSources"], json!([]));
    assert_eq!(json["People"], json!([]));
    assert_eq!(json["Genres"], json!([]));
    assert_eq!(json["BackdropImageTags"], json!([]));
    // Not requested: omitted, and nothing is null.
    for absent in ["MediaStreams", "Studios", "Overview", "Path", "SeasonId"] {
        assert!(!obj.contains_key(absent), "{absent} must be omitted");
    }
    assert!(!obj.values().any(Value::is_null));
}

#[test]
fn items_response_page_shape() {
    let page: ItemsResponse = QueryResult {
        items: vec![episode()],
        total_record_count: 1,
        start_index: Some(0),
    };
    let json = round_trip(&page);
    assert_eq!(json["TotalRecordCount"], 1);
    assert_eq!(json["StartIndex"], 0);
    assert_eq!(json["Items"].as_array().unwrap().len(), 1);
    let empty: ItemsResponse =
        serde_json::from_value(json!({"Items": [], "TotalRecordCount": 0})).unwrap();
    assert!(empty.items.is_empty());
}

#[test]
fn media_source_always_has_its_arrays() {
    let source = MediaSourceInfo {
        protocol: MediaProtocol::File,
        id: id(ID_B),
        path: None,
        kind: MediaSourceType::Default,
        container: Some("mkv".into()),
        size: Some(1_000),
        name: None,
        is_remote: false,
        etag: None,
        run_time_ticks: None,
        bitrate: None,
        video_type: Some("VideoFile".into()),
        supports_transcoding: false,
        supports_direct_stream: true,
        supports_direct_play: true,
        supports_probing: true,
        read_at_native_framerate: false,
        ignore_dts: false,
        ignore_index: false,
        gen_pts_input: false,
        is_infinite_stream: false,
        requires_opening: false,
        requires_closing: false,
        requires_looping: false,
        has_segments: false,
        media_streams: vec![MediaStream {
            index: 0,
            kind: MediaStreamType::Video,
            codec: Some("hevc".into()),
            language: None,
            display_title: None,
            title: None,
            is_default: true,
            is_forced: false,
            is_external: false,
            is_hearing_impaired: false,
            is_interlaced: false,
            is_original: false,
            is_text_subtitle_stream: false,
            supports_external_stream: false,
            height: Some(2160),
            width: Some(3840),
            aspect_ratio: None,
            bit_rate: None,
            bit_depth: Some(10),
            channels: None,
            channel_layout: None,
            sample_rate: None,
            profile: None,
            level: None,
            average_frame_rate: Some(23.976),
            real_frame_rate: None,
            pixel_format: None,
            color_space: None,
            color_transfer: None,
            color_primaries: None,
            color_range: None,
            video_range_type: Some(swiftly_proto::VideoRangeType::Hdr10),
            dv_profile: None,
            dv_level: None,
            dv_bl_signal_compatibility_id: None,
            delivery_method: None,
            delivery_url: None,
            path: None,
        }],
        media_attachments: vec![],
        formats: vec![],
        required_http_headers: BTreeMap::new(),
        default_audio_stream_index: None,
        default_subtitle_stream_index: None,
        transcoding_url: None,
        direct_stream_url: None,
        transcoding_sub_protocol: "http".into(),
        transcoding_container: None,
    };
    let response = PlaybackInfoResponse {
        media_sources: vec![source],
        play_session_id: Some("s1".into()),
        error_code: None,
    };
    let json = round_trip(&response);
    let source = &json["MediaSources"][0];
    assert_eq!(source["Protocol"], "File");
    assert_eq!(source["Type"], "Default");
    assert_eq!(source["MediaAttachments"], json!([]));
    assert_eq!(source["Formats"], json!([]));
    assert_eq!(source["RequiredHttpHeaders"], json!({}));
    assert_eq!(source["MediaStreams"][0]["Width"], 3840);
    assert_eq!(source["MediaStreams"][0]["VideoRangeType"], "HDR10");
    assert_eq!(source["GenPtsInput"], false);
    assert!(json.get("ErrorCode").is_none());
}

#[test]
fn enums_are_strict_but_offer_case_insensitive_parsing() {
    assert!(serde_json::from_value::<BaseItemKind>(json!("movie")).is_err());
    assert!(serde_json::from_value::<BaseItemKind>(json!("Nonsense")).is_err());
    assert_eq!(
        BaseItemKind::parse_ignore_case("movie"),
        Some(BaseItemKind::Movie)
    );
    assert_eq!(
        ItemFields::parse_ignore_case("mediasources"),
        Some(ItemFields::MediaSources)
    );
    assert_eq!(ItemFields::ALL.len(), 49);
    assert_eq!(ItemFields::IsHd.as_str(), "IsHD");
    assert_eq!(
        serde_json::to_value(CollectionType::TvShows).unwrap(),
        json!("tvshows")
    );
    for kind in BaseItemKind::ALL {
        assert_eq!(BaseItemKind::parse(kind.as_str()), Some(*kind));
    }
}

#[test]
fn secrets_are_masked_in_debug_and_display_but_not_on_the_wire() {
    // SEC-66: access token and password.
    let body = AuthenticateUserByName {
        username: "u".into(),
        pw: Some(RedactedString::new("hunter2")),
    };
    assert!(!format!("{body:?}").contains("hunter2"));
    let s = RedactedString::new("hunter2");
    assert_eq!(s.to_string(), "***");
    assert_eq!(format!("{s:?}"), "***");
    assert_eq!(
        serde_json::to_value(&body).unwrap(),
        json!({"Username": "u", "Pw": "hunter2"})
    );
}
