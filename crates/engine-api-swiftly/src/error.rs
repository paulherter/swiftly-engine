//! The v1 error form `{code, message, requestId}` (ARCHITECTURE.md 2.7a). Nothing internal
//! reaches the body.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::EngineError;
use swiftly_proto::v1::ErrorBody;

use crate::error_numbers::{number, number_of, page_of};

tokio::task_local! {
    /// The id of the request being handled; set by the base middleware.
    pub static REQUEST_ID: String;
}

pub fn current_request_id() -> String {
    REQUEST_ID.try_with(Clone::clone).unwrap_or_default()
}

#[derive(Debug)]
pub struct ApiError(pub EngineError);

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError(e)
    }
}

pub fn invalid(message: &str) -> ApiError {
    ApiError(EngineError::invalid("request", message))
}

/// One German sentence for people per error code: what happened and what to do. The apps and the
/// web show it as it is (a message that starts upper case is a sentence for people). Codes that a
/// call site words itself (a quota with its days, a blocked title) carry their own sentence; the
/// one here is the fallback and what `docs/api-v1-errors.md` lists.
pub const SENTENCES: &[(&str, &str)] = &[
    (
        "not_found",
        "Das gibt es nicht oder du darfst es nicht sehen.",
    ),
    ("forbidden", "Das darfst du nicht. Frag einen Admin."),
    (
        "unauthorized",
        "Du bist nicht angemeldet. Melde dich bitte neu an.",
    ),
    (
        "invalid_request",
        "Die Eingabe passt nicht. Prüfe sie und versuch es noch mal.",
    ),
    ("payload_too_large", "Die Datei oder Eingabe ist zu groß."),
    (
        "unsupported_media_type",
        "Dieses Format nimmt der Server nicht an.",
    ),
    (
        "rate_limited",
        "Zu viele Versuche. Warte kurz und versuch es noch mal.",
    ),
    (
        "overloaded",
        "Der Server ist gerade ausgelastet. Versuch es gleich noch mal.",
    ),
    (
        "offline",
        "Der Medienordner ist nicht erreichbar. Prüfe, ob die Platte oder das Netzlaufwerk läuft.",
    ),
    ("tuner_busy", "Alle Tuner belegt"),
    ("live_format_unsupported", "Läuft in Swiftly Player"),
    (
        "external_failed",
        "Ein Dienst, den der Server braucht, antwortet nicht. Versuch es später noch mal.",
    ),
    (
        "timed_out",
        "Das hat dem Server zu lange gedauert. Versuch es noch mal.",
    ),
    (
        "disk_full",
        "Die Platte des Servers ist voll. Ein Admin muss Platz schaffen.",
    ),
    (
        "cursor_expired",
        "Der Abgleich ist zu alt. Die App lädt alles neu.",
    ),
    (
        "capabilities_unknown",
        "Der Server wurde neu gestartet. Die App meldet sich gleich noch mal.",
    ),
    (
        "internal",
        "Auf dem Server ist etwas schiefgelaufen. Versuch es noch mal.",
    ),
    (
        "request_quota_exceeded",
        "Dein Limit für Anfragen ist erreicht. Später geht es wieder.",
    ),
    (
        "request_blocked",
        "Dieser Titel ist gesperrt und kann nicht angefragt werden.",
    ),
    (
        "metadata_off",
        "Filmdaten sind aus. Ein Admin kann sie in den Einstellungen anschalten.",
    ),
    (
        "music_not_set_up",
        "Musik-Anfragen sind auf diesem Server nicht eingerichtet.",
    ),
    (
        "music_folder_read_only",
        "Der Musikordner ist schreibgeschützt.",
    ),
    (
        "server_id_locked",
        "Die Server-ID lässt sich nicht mehr ändern, weil sich schon Geräte angemeldet haben.",
    ),
    (
        "missing_changed",
        "Die Liste hat sich geändert. Es wurde nichts entfernt. Sieh sie dir noch mal an.",
    ),
    (
        "scan_running",
        "Die Mediathek wird gerade eingelesen. Versuch es danach noch mal.",
    ),
    (
        "import_too_large",
        "Der Upload ist größer als das erlaubte Limit.",
    ),
    (
        "invite_gone",
        "Dieser Einladungslink wurde schon benutzt oder ist abgelaufen. Bitte um einen neuen.",
    ),
    ("plugin_invalid", "Das ist kein gültiges Plugin."),
    (
        "plugin_too_new",
        "Das Plugin braucht eine neuere Version von Swiftly Engine.",
    ),
    ("plugin_unreachable", "Die Quelle antwortet nicht."),
    (
        "plugin_no_list",
        "Unter dieser Adresse gibt es keine Plugin-Liste.",
    ),
    (
        "plugin_changed",
        "Die Datei passt nicht zu dieser Version. Frag bei der Quelle nach.",
    ),
    ("plugin_no_address", "Diese Adresse ist nicht erreichbar."),
    (
        "plugin_other_source",
        "Das Plugin ist schon aus einer anderen Quelle installiert. Entferne es zuerst.",
    ),
    (
        "plugin_expired",
        "Das hat zu lange gedauert. Wähl das Plugin noch mal aus.",
    ),
    (
        "plugin_incomplete",
        "Füll erst die Einstellungen des Plugins aus.",
    ),
];

/// The sentence for a code; `None` for a code nobody wrote one for (the test forbids that).
pub fn sentence(code: &str) -> Option<&'static str> {
    SENTENCES.iter().find(|(c, _)| *c == code).map(|(_, s)| *s)
}

fn said(code: &str) -> String {
    sentence(code).unwrap_or_default().into()
}

/// The sentence for an outside service that failed, by its name (TMDB off or silent, Seerr, the
/// music database); any other service gets the general one.
pub fn external_sentence(provider: &str) -> String {
    match provider {
        "seerr" => "Seerr antwortet nicht. Prüfe die Adresse und den Schlüssel in den Einstellungen.".into(),
        "tmdb" => "Die Titeldatenbank (TMDB) ist nicht eingerichtet oder antwortet nicht. Ein Admin kann das in den Einstellungen prüfen.".into(),
        "musicbrainz" => "MusicBrainz antwortet nicht. Versuch es später noch mal.".into(),
        "radarr" | "sonarr" | "lidarr" => format!(
            "{} antwortet nicht. Ein Admin sollte die Verbindung in den Einstellungen prüfen.",
            match provider { "radarr" => "Radarr", "sonarr" => "Sonarr", _ => "Lidarr" }
        ),
        "slskd" => "Die Musiksuche (slskd) antwortet nicht. Ein Admin sollte die Verbindung in den Einstellungen prüfen.".into(),
        _ => said("external_failed"),
    }
}

/// What the app shows for a playback reason (`play` answer, `reasons`): why the file is not played
/// as it is.
pub fn reason_sentence(r: swiftly_proto::v1::play::Reason) -> &'static str {
    use swiftly_proto::v1::play::Reason as R;
    match r {
        R::ContainerUnsupported => "Dieses Dateiformat spielt das Gerät nicht direkt ab.",
        R::VideoCodecUnsupported => "Dieses Video-Format spielt das Gerät nicht direkt ab.",
        R::AudioCodecUnsupported => "Diesen Ton spielt das Gerät nicht direkt ab.",
        R::ResolutionTooHigh => "Das Bild ist größer, als das Gerät abspielen kann.",
        R::BitrateTooHigh => "Die Datei braucht mehr Datenrate, als die Verbindung zulässt.",
        R::HdrUnsupported => "Dieses Gerät zeigt kein HDR.",
        R::NoTranscoder => "Der Server kann dieses Video nicht umwandeln, weil ffmpeg fehlt.",
        R::TranscodingOff => {
            "Das Video müsste umgewandelt werden, das ist auf diesem Server ausgeschaltet. Ein Admin kann es unter Einstellungen \u{203a} Transcoding anschalten."
        }
        R::TranscodingNotAllowed => {
            "Das Video müsste umgewandelt werden, das darf dein Konto auf diesem Server nicht. Ein Admin kann es bei deiner Person erlauben."
        }
        R::AudioTrackSelected => "Für diese Tonspur muss der Server das Video umwandeln.",
        R::SubtitleExtraction => "Der Untertitel wird aus der Datei geholt.",
        R::SubtitleBurnIn => "Der Untertitel wird ins Bild eingebrannt.",
        R::NotProbed => {
            "Der Server hat diese Datei noch nicht gelesen. Versuch es gleich noch mal."
        }
        R::BitrateUnknown => {
            "Wie viel Datenrate die Datei braucht, steht nicht fest. Sie gilt als zu groß für die gewählte Qualität."
        }
        R::DolbyVisionUnconvertible => {
            "Dieses Dolby-Vision-Video lässt sich nicht ohne falsche Farben umwandeln."
        }
        R::PlaybackFailed => {
            "Die Datei lief auf dem ersten Weg nicht, darum nimmt der Server den nächsten."
        }
        R::Unknown => "Das Video lässt sich so nicht abspielen.",
    }
}

/// The rule texts that Jellyfin clients read in English, as a German sentence for the Swiftly apps.
fn german_denial(why: &str) -> String {
    match why {
        "User is not allowed access at this time." => {
            "Zu dieser Zeit darfst du nicht auf Swiftly zugreifen.".into()
        }
        "User is not allowed access from this device." => {
            "Von diesem Gerät aus darfst du dich nicht anmelden.".into()
        }
        "User is at their maximum number of sessions." => {
            "Du bist schon auf so vielen Geräten angemeldet, wie erlaubt ist.".into()
        }
        engine_core::HOME_UNSURE => {
            "Der Server kann nicht sicher erkennen, dass du zu Hause bist. Melde dich mit deinem Passwort an. Hast du keins, frag einen Admin.".into()
        }
        other => other.into(),
    }
}

/// Status, stable code and public message of an engine error.
pub fn describe(e: &EngineError) -> (StatusCode, &'static str, String) {
    match e {
        EngineError::NotFound => (StatusCode::NOT_FOUND, "not_found", said("not_found")),
        EngineError::Forbidden => (StatusCode::FORBIDDEN, "forbidden", said("forbidden")),
        EngineError::Denied(why) => (StatusCode::FORBIDDEN, "forbidden", german_denial(why)),
        EngineError::Unauthenticated => (
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            said("unauthorized"),
        ),
        EngineError::Invalid { field, message } => (
            StatusCode::BAD_REQUEST,
            "invalid_request",
            // A sentence for people (it starts upper case) goes out as it is, the web shows it;
            // a developer note keeps its field.
            if message.starts_with(char::is_uppercase) {
                message.clone()
            } else {
                format!("{field}: {message}")
            },
        ),
        EngineError::Busy { .. } => (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            said("rate_limited"),
        ),
        EngineError::Overloaded { .. } => (
            StatusCode::SERVICE_UNAVAILABLE,
            "overloaded",
            said("overloaded"),
        ),
        EngineError::Offline { .. } => {
            (StatusCode::SERVICE_UNAVAILABLE, "offline", said("offline"))
        }
        EngineError::External { provider }
            if provider == engine_livetv::hdhomerun::BUSY_PROVIDER =>
        {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "tuner_busy",
                engine_livetv::hdhomerun::BUSY_TEXT.into(),
            )
        }
        EngineError::External { provider } => (
            StatusCode::BAD_GATEWAY,
            "external_failed",
            external_sentence(provider),
        ),
        EngineError::DiskFull => (
            StatusCode::INSUFFICIENT_STORAGE,
            "disk_full",
            said("disk_full"),
        ),
        EngineError::CursorExpired => (StatusCode::GONE, "cursor_expired", said("cursor_expired")),
        EngineError::Refused {
            code,
            message,
            retry_after,
        } => (
            if retry_after.is_some() {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::FORBIDDEN
            },
            code,
            message.clone(),
        ),
        EngineError::Conflict { code, message } => (StatusCode::CONFLICT, code, message.clone()),
        EngineError::CapabilitiesUnknown => (
            StatusCode::CONFLICT,
            "capabilities_unknown",
            said("capabilities_unknown"),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            said("internal"),
        ),
    }
}

/// The log says the same number the person reads. A connected service that fails is worth a line; what one person may not
/// do or typed wrong is not (its message can hold what they typed).
fn note(status: StatusCode, code: &str, number: Option<&str>, e: &EngineError) {
    let number = number.unwrap_or_default();
    // E53x is about the person who asks: a limit, a blocked title.
    let service =
        (number.starts_with("E5") || number.starts_with("E6")) && !number.starts_with("E53");
    if status.is_server_error() {
        tracing::error!(number, code, error = %e, "request failed");
    } else if service {
        tracing::warn!(number, code, "request refused");
    } else {
        tracing::debug!(number, code, "request refused");
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = describe(&self.0);
        let number = number_of(&self.0, code);
        note(status, code, number, &self.0);
        let body = ErrorBody {
            code: code.into(),
            message,
            request_id: current_request_id(),
            number: number.map(Into::into),
            number_page: page_of(number),
        };
        let mut r = (status, Json(body)).into_response();
        let retry = match &self.0 {
            EngineError::Busy { retry_after } | EngineError::Overloaded { retry_after } => {
                Some(*retry_after)
            }
            EngineError::Refused { retry_after, .. } => *retry_after,
            _ => None,
        };
        if let Some(retry_after) = retry
            && let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string())
        {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
        r
    }
}

/// An extractor rejection (bad JSON, bad query, bad path) in the v1 error form.
#[derive(Debug)]
pub struct Rejected(pub StatusCode, pub &'static str, pub String);

impl Rejected {
    /// Maps an axum rejection status to a stable code; the body never carries parser detail.
    pub fn from_status(status: StatusCode) -> Self {
        let code = match status {
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
            _ => "invalid_request",
        };
        let message = said(code);
        let status = if status == StatusCode::UNPROCESSABLE_ENTITY {
            StatusCode::BAD_REQUEST
        } else {
            status
        };
        Rejected(status, code, message)
    }
}

impl IntoResponse for Rejected {
    fn into_response(self) -> Response {
        let number = number(self.1, "");
        tracing::debug!(number, code = self.1, "request refused");
        let body = ErrorBody {
            code: self.1.into(),
            message: self.2,
            request_id: current_request_id(),
            number: number.map(Into::into),
            number_page: page_of(number),
        };
        (self.0, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_seerr_is_named() {
        let (status, code, msg) = describe(&EngineError::External {
            provider: "seerr".into(),
        });
        assert_eq!((status, code), (StatusCode::BAD_GATEWAY, "external_failed"));
        assert!(msg.contains("Seerr"), "{msg}");
        assert!(msg.starts_with("Seerr antwortet nicht"), "{msg}");
        let (_, _, other) = describe(&EngineError::External {
            provider: "tmdb".into(),
        });
        assert!(other.contains("TMDB"), "{other}");
        let (_, _, any) = describe(&EngineError::External {
            provider: "irgendwas".into(),
        });
        assert_eq!(any, said("external_failed"));
    }

    #[test]
    fn a_sentence_for_people_goes_out_without_its_field() {
        let text = "Keine Verbindung. Stimmt die Adresse und läuft der Dienst?";
        let (status, _, msg) = describe(&EngineError::invalid("service", text));
        assert_eq!((status, msg.as_str()), (StatusCode::BAD_REQUEST, text));
        let (_, _, dev) = describe(&EngineError::invalid("url", "must start with http"));
        assert_eq!(dev, "url: must start with http");
    }

    #[test]
    fn a_refused_rule_has_its_own_key_and_status() {
        let quota = EngineError::Refused {
            code: "request_quota_exceeded",
            message: "Limit erreicht".into(),
            retry_after: Some(std::time::Duration::from_secs(60)),
        };
        let (status, code, msg) = describe(&quota);
        assert_eq!(
            (status, code, msg.as_str()),
            (
                StatusCode::TOO_MANY_REQUESTS,
                "request_quota_exceeded",
                "Limit erreicht"
            )
        );
        let blocked = EngineError::Refused {
            code: "request_blocked",
            message: "gesperrt".into(),
            retry_after: None,
        };
        assert_eq!(
            describe(&blocked).0,
            StatusCode::FORBIDDEN,
            "a block does not lift by itself"
        );
    }
}
