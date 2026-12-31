//! The error numbers people read and look up (`docs/error-codes.json`, SE-025). A number never changes and is never used
//! again. The table and the file hold the same (tests/it/error_numbers.rs), so a new word needs an entry in both.

use engine_domain::EngineError;
use engine_requests::{ArrError, lidarr, slskd};

/// `(word, case, number)`; the case is empty for the general meaning of a word.
pub const NUMBERS: &[(&str, &str, &str)] = &[
    ("unauthorized", "", "E101"),
    ("forbidden", "", "E102"),
    ("forbidden", "hours", "E103"),
    ("forbidden", "device", "E104"),
    ("forbidden", "sessions", "E105"),
    ("rate_limited", "", "E106"),
    ("invite_gone", "", "E107"),
    ("offline", "", "E201"),
    ("disk_full", "", "E202"),
    ("overloaded", "", "E203"),
    ("timed_out", "", "E204"),
    ("internal", "", "E205"),
    ("internal", "database", "E206"),
    ("internal", "file", "E207"),
    ("starting", "", "E208"),
    ("server_id_locked", "", "E209"),
    ("invalid_request", "", "E210"),
    ("payload_too_large", "", "E211"),
    ("unsupported_media_type", "", "E212"),
    ("import_too_large", "", "E213"),
    ("external_failed", "", "E214"),
    ("capabilities_unknown", "", "E301"),
    ("transcoding_off", "", "E302"),
    ("transcoding_not_allowed", "", "E303"),
    ("audio_codec_unsupported", "", "E304"),
    ("container_unsupported", "", "E304"),
    ("hdr_unsupported", "", "E304"),
    ("resolution_too_high", "", "E304"),
    ("video_codec_unsupported", "", "E304"),
    ("not_found", "", "E401"),
    ("cursor_expired", "", "E402"),
    ("metadata_off", "", "E403"),
    ("external_failed", "tmdb.silent", "E404"),
    ("scan_running", "", "E405"),
    ("missing_changed", "", "E406"),
    ("external_failed", "opensubtitles.silent", "E407"),
    ("delete_locked", "", "E430"),
    ("delete_elsewhere", "", "E431"),
    ("delete_running", "", "E432"),
    ("delete_changed", "", "E433"),
    ("list_missing", "", "E434"),
    ("list_unconfirmed", "", "E435"),
    ("list_changed", "", "E436"),
    ("part_unknown", "", "E437"),
    ("title_empty", "", "E438"),
    ("title_ids_clash", "", "E439"),
    ("title_id_missing", "", "E440"),
    ("no_service", "", "E441"),
    ("files_unknown", "", "E442"),
    ("service_title_unclear", "", "E443"),
    ("service_files_unclear", "", "E444"),
    ("file_not_in_library", "", "E445"),
    ("file_ambiguous", "", "E446"),
    ("file_not_seen", "", "E447"),
    ("file_changed", "", "E448"),
    ("hidden", "", "E449"),
    ("file_hidden", "", "E450"),
    ("file_season_differs", "", "E451"),
    ("file_place_unclear", "", "E452"),
    ("file_came_in", "", "E453"),
    ("file_two_services", "", "E454"),
    ("file_two_titles", "", "E455"),
    ("file_beside_unsafe", "", "E456"),
    ("folder_unclear", "", "E457"),
    ("file_link", "", "E458"),
    ("file_season_unknown", "", "E459"),
    ("service_folders_unclear", "", "E460"),
    ("folder_other_title", "", "E461"),
    ("folder_read_only", "", "E462"),
    ("engine_refused", "", "E463"),
    ("tied_blocked", "", "E464"),
    ("tied_alone", "", "E465"),
    ("download_shared", "", "E466"),
    ("download_other_season", "", "E467"),
    ("other_season", "", "E468"),
    ("delete_unfinished", "", "E469"),
    ("delete_stopped", "", "E470"),
    ("service_busy", "", "E471"),
    ("service_refused", "", "E472"),
    ("still_watched", "", "E473"),
    ("download_stuck", "", "E474"),
    ("file_still_there", "", "E475"),
    ("requests_left", "", "E476"),
    ("version_left", "", "E477"),
    ("library_left", "", "E478"),
    ("external_failed", "radarr.silent", "E501"),
    ("invalid_request", "radarr.silent", "E501"),
    ("service_gone", "radarr.silent", "E501"),
    ("service_silent", "radarr.silent", "E501"),
    ("invalid_request", "radarr.key", "E502"),
    ("service_key", "radarr.key", "E502"),
    ("invalid_request", "radarr.address", "E503"),
    ("invalid_request", "radarr.redirect", "E504"),
    ("invalid_request", "radarr.error", "E505"),
    ("invalid_request", "radarr.folder", "E506"),
    ("external_failed", "sonarr.silent", "E511"),
    ("invalid_request", "sonarr.silent", "E511"),
    ("service_gone", "sonarr.silent", "E511"),
    ("service_silent", "sonarr.silent", "E511"),
    ("invalid_request", "sonarr.key", "E512"),
    ("service_key", "sonarr.key", "E512"),
    ("invalid_request", "sonarr.address", "E513"),
    ("invalid_request", "sonarr.redirect", "E514"),
    ("invalid_request", "sonarr.error", "E515"),
    ("invalid_request", "sonarr.folder", "E516"),
    ("external_failed", "seerr.silent", "E521"),
    ("request_quota_exceeded", "", "E531"),
    ("request_blocked", "", "E532"),
    ("conflict", "", "E533"),
    ("invalid_request", "already_requested", "E534"),
    ("external_failed", "lidarr.silent", "E601"),
    ("invalid_request", "lidarr.silent", "E601"),
    ("invalid_request", "lidarr.key", "E602"),
    ("invalid_request", "lidarr.address", "E603"),
    ("invalid_request", "lidarr.redirect", "E604"),
    ("invalid_request", "lidarr.error", "E605"),
    ("invalid_request", "lidarr.busy", "E606"),
    ("external_failed", "slskd.silent", "E611"),
    ("invalid_request", "slskd.silent", "E611"),
    ("invalid_request", "slskd.key", "E612"),
    ("invalid_request", "slskd.address", "E613"),
    ("invalid_request", "slskd.redirect", "E614"),
    ("invalid_request", "slskd.error", "E615"),
    ("invalid_request", "prowlarr.silent", "E621"),
    ("invalid_request", "prowlarr.key", "E622"),
    ("invalid_request", "prowlarr.address", "E623"),
    ("invalid_request", "prowlarr.redirect", "E624"),
    ("invalid_request", "prowlarr.error", "E625"),
    ("invalid_request", "sabnzbd.silent", "E631"),
    ("invalid_request", "sabnzbd.key", "E632"),
    ("invalid_request", "sabnzbd.address", "E633"),
    ("invalid_request", "sabnzbd.redirect", "E634"),
    ("invalid_request", "sabnzbd.error", "E635"),
    ("external_failed", "musicbrainz.silent", "E641"),
    ("music_not_set_up", "", "E642"),
    ("music_folder_read_only", "", "E643"),
    ("tuner_busy", "", "E701"),
    ("live_format_unsupported", "", "E702"),
    ("external_failed", "tuner.silent", "E703"),
    ("forbidden", "home_unsure", "E801"),
    ("plugin_invalid", "", "E811"),
    ("plugin_too_new", "", "E812"),
    ("plugin_unreachable", "", "E813"),
    ("plugin_expired", "", "E814"),
    ("plugin_incomplete", "", "E815"),
    ("plugin_no_list", "", "E816"),
    ("plugin_changed", "", "E817"),
    ("plugin_other_source", "", "E818"),
    ("plugin_no_address", "", "E819"),
];

/// Numbers the website has no entry for (`"page": false` in the file): people see them without a link.
pub const WITHOUT_PAGE: &[&str] = &[
    "E611", "E612", "E613", "E614", "E615", "E621", "E622", "E623", "E624", "E625", "E631", "E632",
    "E633", "E634", "E635",
];

/// `false` for a number without a page, nothing for all others: what goes out as `numberPage`.
pub fn page_of(number: Option<&str>) -> Option<bool> {
    number
        .is_some_and(|n| WITHOUT_PAGE.contains(&n))
        .then_some(false)
}

/// The number of `word` in `case`, else that of the word alone.
pub fn number(word: &str, case: &str) -> Option<&'static str> {
    let of = |c: &str| {
        NUMBERS
            .iter()
            .find(|r| r.0 == word && r.1 == c)
            .map(|r| r.2)
    };
    of(case).or_else(|| of(""))
}

/// The number of an engine error with the word it goes out with.
pub fn number_of(e: &EngineError, word: &str) -> Option<&'static str> {
    number(word, &case_of(e))
}

/// What a right was refused for, which service failed and how: the word alone does not say it.
fn case_of(e: &EngineError) -> String {
    match e {
        EngineError::Denied(why) => match *why {
            "User is not allowed access at this time." => "hours",
            "User is not allowed access from this device." => "device",
            "User is at their maximum number of sessions." => "sessions",
            engine_core::HOME_UNSURE => "home_unsure",
            _ => "",
        }
        .into(),
        EngineError::Db(_) => "database".into(),
        EngineError::Io(_) => "file".into(),
        EngineError::External { provider } => format!("{provider}.silent"),
        EngineError::Invalid { message, .. } if message.ends_with(ALREADY_REQUESTED) => {
            "already_requested".into()
        }
        EngineError::Invalid { field, message } => service_case(field, message),
        _ => String::new(),
    }
}

/// How `engine-requests` ends its notes about a second request for the same thing.
const ALREADY_REQUESTED: &str = "already requested";
/// Its sentence for a folder Radarr or Sonarr does not have.
const NO_SUCH_FOLDER: &str = "Der gewählte Ordner ist kein Stammordner dieses Dienstes.";

/// `radarr.key` and the like, from the sentence `engine-requests` words for the administrator.
fn service_case(field: &str, message: &str) -> String {
    let (name, texts): (_, fn(&ArrError) -> String) = match field {
        "radarr" | "sonarr" => (field, ArrError::user_text),
        "lidarr" => ("lidarr", lidarr::user_text),
        "slskd" => ("slskd", slskd::user_text),
        "prowlarrUrl" => return named_case("prowlarr", "Prowlarr", message),
        "sabUrl" => return named_case("sabnzbd", "SABnzbd", message),
        _ => return String::new(),
    };
    let is = |e: ArrError| texts(&e) == message;
    let error = texts(&ArrError::Http(0, String::new()));
    let what = if message == NO_SUCH_FOLDER {
        "folder"
    } else if name == "lidarr" && message == lidarr::BUSY_TEXT {
        "busy"
    } else if is(ArrError::Network(String::new())) {
        "silent"
    } else if is(ArrError::Unauthorized) {
        "key"
    } else if is(ArrError::Redirected) {
        "redirect"
    } else if is(ArrError::NotFound)
        || is(ArrError::Parse)
        || message.starts_with("Unter dieser Adresse antwortet ")
    {
        "address"
    } else if message.starts_with(error.trim_end_matches("0."))
        || is(ArrError::Http(429, String::new()))
    {
        "error"
    } else {
        return String::new();
    };
    format!("{name}.{what}")
}

/// The same for the two services of Usenet, whose sentences start with their name.
fn named_case(name: &str, who: &str, message: &str) -> String {
    let what = if message == format!("{who} antwortet nicht.") {
        "silent"
    } else if message == format!("{who} lehnt den Schlüssel ab.") {
        "key"
    } else if message == format!("Unter dieser Adresse antwortet kein {who}.")
        || message == format!("Die Antwort passt nicht zu {who}. Stimmt die Adresse?")
    {
        "address"
    } else if message == format!("{who}: {}", ArrError::Redirected.user_text()) {
        "redirect"
    } else if message.starts_with(&format!("{who} antwortet mit Fehler ")) {
        "error"
    } else {
        return String::new();
    };
    format!("{name}.{what}")
}

/// Names Radarr or Sonarr in an error that speaks of "the service", so that it gets the number of that one.
pub(crate) fn of_service(e: EngineError, kind: engine_domain::requests::ArrKind) -> EngineError {
    use engine_domain::requests::ArrKind;
    match e {
        EngineError::Invalid { field, message } if field == "service" || field == "root" => {
            let name = match kind {
                ArrKind::Radarr => "radarr",
                ArrKind::Sonarr => "sonarr",
            };
            // A developer note keeps its field, it goes out with it.
            let people = message.starts_with(char::is_uppercase);
            EngineError::invalid(if people { name.to_owned() } else { field }, message)
        }
        e => e,
    }
}
