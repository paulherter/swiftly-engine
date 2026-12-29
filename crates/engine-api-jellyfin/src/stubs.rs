//! Routes of the `stubs` area (COMPAT-1): the small answers third-party Jellyfin apps probe
//! (settings pages of the official web client, Finamp, Streamyfin, Infuse) for features the
//! engine does not have or does not need. Shapes follow Jellyfin's DTOs (logic only).

use axum::Json;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::ci::{PId, PName};
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::handlers::admin_only;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/devices/options",
            &["GET", "POST"],
            get(device_options).post(device_options_set),
        ),
        ("/devices/info", &["GET"], get(device_info)),
        ("/localization/options", &["GET"], get(loc_options)),
        ("/localization/cultures", &["GET"], get(loc_cultures)),
        ("/localization/countries", &["GET"], get(loc_countries)),
        ("/localization/parentalratings", &["GET"], get(loc_ratings)),
        (
            "/clientlog/document",
            &["POST"],
            post(client_log).layer(DefaultBodyLimit::max(1024 * 1024)),
        ),
        ("/packages", &["GET"], get(packages)),
        ("/packages/{name}", &["GET"], get(package)),
        ("/repositories", &["GET"], get(repositories)),
        (
            "/items/{id}/additionalparts",
            &["GET"],
            get(crate::handlers::additional_parts),
        ),
        (
            "/videos/{id}/additionalparts",
            &["GET"],
            get(crate::handlers::additional_parts),
        ),
        ("/items/{id}/themesongs", &["GET"], get(theme_media)),
        ("/items/{id}/themevideos", &["GET"], get(theme_media)),
        ("/items/{id}/thememedia", &["GET"], get(theme_media_all)),
        ("/system/wakeonlaninfo", &["GET"], get(wake_on_lan)),
        ("/auth/providers", &["GET"], get(auth_providers)),
        (
            "/auth/passwordresetproviders",
            &["GET"],
            get(auth_providers),
        ),
    ]
}

/// `GET /Devices/Options?id=`: no custom device names.
async fn device_options(a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    Ok(Json(json!({"CustomName": null})))
}

/// `POST /Devices/Options?id=`: accepted, nothing stored (device names come from the client).
async fn device_options_set(a: Authed) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /Devices/Info?id=`: the device row, 404 when unknown.
async fn device_info(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let id = a
        .query
        .get("id")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| bad_request("id is required"))?
        .to_owned();
    let s = a.session;
    let list = blocking(&st.core, move |c| c.devices(&s)).await?;
    let found = list.iter().find(|(d, _)| d.device_id == id);
    let Some((d, user)) = found else {
        return Err(engine_domain::EngineError::NotFound.into());
    };
    Ok(Json(json!({
        "Name": d.name, "Id": d.device_id, "LastUserName": user, "AppName": d.app,
        "AppVersion": d.app_version, "LastUserId": d.user_id,
    })))
}

async fn loc_options(_a: Authed) -> Json<Value> {
    Json(json!([
        {"Name": "English", "Value": "en-US"},
        {"Name": "Deutsch", "Value": "de"},
    ]))
}

const CULTURES: &[(&str, &str, &str, &str)] = &[
    ("English", "en", "eng", "English"),
    ("German", "de", "ger", "German"),
    ("French", "fr", "fre", "French"),
    ("Spanish", "es", "spa", "Spanish"),
    ("Italian", "it", "ita", "Italian"),
    ("Japanese", "ja", "jpn", "Japanese"),
    ("Korean", "ko", "kor", "Korean"),
    ("Chinese", "zh", "chi", "Chinese"),
    ("Russian", "ru", "rus", "Russian"),
    ("Portuguese", "pt", "por", "Portuguese"),
    ("Dutch", "nl", "dut", "Dutch"),
    ("Polish", "pl", "pol", "Polish"),
    ("Turkish", "tr", "tur", "Turkish"),
    ("Swedish", "sv", "swe", "Swedish"),
];

async fn loc_cultures(_a: Authed) -> Json<Value> {
    Json(Value::Array(
        CULTURES
            .iter()
            .map(|(name, two, three, display)| {
                json!({
                    "Name": name, "DisplayName": display,
                    "TwoLetterISOLanguageName": two,
                    "ThreeLetterISOLanguageName": three,
                    "ThreeLetterISOLanguageNames": [three],
                })
            })
            .collect(),
    ))
}

const COUNTRIES: &[(&str, &str, &str)] = &[
    ("United States", "US", "USA"),
    ("United Kingdom", "GB", "GBR"),
    ("Germany", "DE", "DEU"),
    ("France", "FR", "FRA"),
    ("Spain", "ES", "ESP"),
    ("Italy", "IT", "ITA"),
    ("Japan", "JP", "JPN"),
    ("Canada", "CA", "CAN"),
    ("Australia", "AU", "AUS"),
    ("Austria", "AT", "AUT"),
    ("Switzerland", "CH", "CHE"),
    ("Netherlands", "NL", "NLD"),
];

async fn loc_countries(_a: Authed) -> Json<Value> {
    Json(Value::Array(
        COUNTRIES
            .iter()
            .map(|(name, two, three)| {
                json!({
                    "Name": two, "DisplayName": name,
                    "TwoLetterISORegionName": two, "ThreeLetterISORegionName": three,
                })
            })
            .collect(),
    ))
}

async fn loc_ratings(_a: Authed) -> Json<Value> {
    let r: &[(&str, u8)] = &[
        ("G", 1),
        ("PG", 5),
        ("PG-13", 7),
        ("R", 9),
        ("NC-17", 10),
        ("TV-Y", 1),
        ("TV-PG", 5),
        ("TV-14", 7),
        ("TV-MA", 9),
        ("FSK 0", 1),
        ("FSK 6", 3),
        ("FSK 12", 5),
        ("FSK 16", 7),
        ("FSK 18", 9),
    ];
    Json(Value::Array(
        r.iter()
            .map(|(n, v)| json!({"Name": n, "Value": v}))
            .collect(),
    ))
}

/// `POST /ClientLog/Document`: a client uploads its log; the engine keeps none and says so with
/// the file name Jellyfin's answer carries.
async fn client_log(_a: Authed, body: axum::body::Bytes) -> Json<Value> {
    let _ = body.len();
    Json(json!({"FileName": "client.log"}))
}

/// `GET /Packages` and `/Repositories`: no plugin catalogue, and none of ours ever (nothing may
/// depend on a server of ours). Extensions: `docs/API.md` "Webhooks and events".
async fn packages(_a: Authed) -> Json<Vec<Value>> {
    Json(Vec::new())
}

/// `GET /Repositories`: Jellyfin's `RequiresElevation`; the list is empty like the catalogue.
async fn repositories(a: Authed) -> ApiResult<Json<Vec<Value>>> {
    admin_only(&a)?;
    Ok(Json(Vec::new()))
}

async fn package(_a: Authed, Path(PName(_name)): Path<PName>) -> Result<Json<Value>, ApiError> {
    Err(engine_domain::EngineError::NotFound.into())
}

async fn theme_media(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    blocking(&st.core, move |c| c.item(&s, id).map(|_| ())).await?;
    Ok(Json(json!({
        "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": id.to_string(),
    })))
}

async fn theme_media_all(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    blocking(&st.core, move |c| c.item(&s, id).map(|_| ())).await?;
    let empty =
        json!({"Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": id.to_string()});
    Ok(Json(json!({
        "ThemeVideosResult": empty, "ThemeSongsResult": empty, "SoundtrackSongsResult": empty,
    })))
}

async fn wake_on_lan(_a: Authed) -> Json<Value> {
    Json(json!([]))
}

/// `GET /Auth/Providers` and `/Auth/PasswordResetProviders`: administrators only, as Jellyfin's
/// `RequiresElevation` (the answer is the list of sign-in methods of the dashboard).
async fn auth_providers(a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    Ok(Json(
        json!([{"Name": "Default", "Id": "Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider"}]),
    ))
}
