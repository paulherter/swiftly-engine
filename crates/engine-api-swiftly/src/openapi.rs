//! The OpenAPI document of v1 (`GET /swiftly/v1/openapi.json`, feature `openapi`).
//!
//! Schemas come from the wire types (`utoipa::ToSchema` in `swiftly-proto`); paths come from the
//! one route table, so a registered route can never be missing here. A few routes also name their
//! request and answer schema. The frozen copy in `tests/openapi/swiftly-v1.json` and the
//! additive-only test keep the contract from shrinking (`tests/openapi.rs`).

use axum::Json;
use serde_json::{Value, json};
use swiftly_proto::livetv as l;
use swiftly_proto::v1 as w;
use swiftly_proto::v1::books as b;
use swiftly_proto::v1::play as p;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Swiftly Engine API",
        version = "1.0",
        description = "The Swiftly API of Swiftly Engine, mounted at /swiftly/v1. Additive-only: fields and routes are never removed or renamed within v1."
    ),
    components(schemas(
        w::ErrorBody,
        b::BookKind,
        b::BookCover,
        b::BookCard,
        b::BookPage,
        b::BookPart,
        b::BookChapter,
        b::BookDetail,
        b::BookPlay,
        b::BookPlayPart,
        b::BookProgressRequest,
        b::BookProgress,
        w::Problem,
        w::PublicProblem,
        w::Severity,
        w::HealthStatus,
        w::Health,
        w::AdminHealth,
        w::Light,
        w::System,
        w::LoginRequest,
        w::LoginResponse,
        w::User,
        w::PublicUser,
        w::Me,
        w::QuickConnectRequest,
        w::QuickConnectStart,
        w::QuickConnectPoll,
        w::QuickConnectInfo,
        w::SetupRequest,
        w::LibraryKind,
        w::Library,
        w::UnreadFiles,
        w::LibraryList,
        w::ItemKind,
        w::MediaFile,
        w::OptimizedInfo,
        w::StreamKind,
        w::Stream,
        w::StudioRef,
        w::RemoteTrailer,
        w::LatestPage,
        w::UserData,
        w::UserDataPatch,
        w::LatestRow,
        w::Home,
        w::HomeLayout,
        w::HomeBecause,
        w::HomeSeries,
        w::HomeSection,
        w::DiscoverHome,
        w::DiscoverRow,
        w::DiscoverItem,
        w::DiscoverStatus,
        w::RequestsHome,
        w::Item,
        w::ImageRef,
        w::CollectionRef,
        w::IdentifySearchRequest,
        w::IdentifyCandidate,
        w::IdentifyCandidates,
        w::IdentifyRequest,
        w::ItemEditRequest,
        w::EpisodeBatchRequest,
        w::ListChangeRequest,
        w::EditPersonLine,
        w::ItemEditState,
        w::ItemRefreshRequest,
        w::LibraryOptionsView,
        w::LibraryOptionsPatch,
        w::RemoteImageOffer,
        w::RemoteImageList,
        w::SetRemoteImageRequest,
        w::Person,
        w::PeoplePage,
        w::PersonDetail,
        w::ItemPage,
        w::LetterEntry,
        w::LetterIndex,
        w::NextEpisode,
        w::NextMode,
        w::GenreCount,
        w::GenreList,
        w::ExtraKind,
        w::Extra,
        w::ExtraList,
        w::PhotoInfo,
        w::Change,
        w::SyncPage,
        p::Capabilities,
        p::PlayMethod,
        p::Reason,
        p::CapabilitiesId,
        p::PrepareRequest,
        p::PrepareResponse,
        p::PlanRequest,
        p::PlanFont,
        p::PlanStream,
        p::PlanSubtitle,
        p::SubtitleDelivery,
        p::PlanResponse,
        p::SegmentKind,
        p::PlanSegment,
        p::PlanTrickplay,
        p::PlanChapter,
        p::PlanVersion,
        p::PlanPart,
        p::PlanLevel,
        p::BandwidthLast,
        p::ProgressRequest,
        p::StopRequest,
        p::SearchResults,
        p::PersonHit
    ))
)]
struct Doc;

/// Live TV for people (LIVE-3): its own schema list, merged into the document, so the list above
/// stays the one place other areas add to.
#[derive(OpenApi)]
#[openapi(components(schemas(
    l::StreamHealth,
    l::ProgramKind,
    l::LiveInfo,
    l::LiveProgram,
    l::LiveAlternate,
    l::LiveChannel,
    l::LiveChannelPage,
    l::LiveGroup,
    l::LiveGroupList,
    l::LiveGuideRow,
    l::LiveGuidePage,
    l::LiveProgramDetail,
    l::LivePlanRequest,
    l::LiveAccept,
    l::LivePlan
)))]
struct LiveDoc;

/// The same table for the Live TV routes.
const LIVE_BODIES: &[(&str, &str, Option<&str>, Option<&str>)] = &[
    ("GET", "/livetv", None, Some("LiveInfo")),
    ("GET", "/livetv/channels", None, Some("LiveChannelPage")),
    ("GET", "/livetv/channels/{id}", None, Some("LiveChannel")),
    (
        "PUT",
        "/livetv/channels/{id}/favorite",
        None,
        Some("LiveChannel"),
    ),
    (
        "DELETE",
        "/livetv/channels/{id}/favorite",
        None,
        Some("LiveChannel"),
    ),
    ("GET", "/livetv/groups", None, Some("LiveGroupList")),
    ("GET", "/livetv/guide", None, Some("LiveGuidePage")),
    (
        "GET",
        "/livetv/programs/{id}",
        None,
        Some("LiveProgramDetail"),
    ),
    (
        "POST",
        "/livetv/plan",
        Some("LivePlanRequest"),
        Some("LivePlan"),
    ),
];

/// `(method, path, request schema, answer schema)` of the routes that name their bodies.
const BODIES: &[(&str, &str, Option<&str>, Option<&str>)] = &[
    ("GET", "/health", None, Some("Health")),
    ("GET", "/system", None, Some("System")),
    ("GET", "/system/health", None, Some("AdminHealth")),
    ("POST", "/setup", Some("SetupRequest"), None),
    (
        "POST",
        "/auth/login",
        Some("LoginRequest"),
        Some("LoginResponse"),
    ),
    ("GET", "/libraries", None, Some("LibraryList")),
    ("GET", "/items", None, Some("ItemPage")),
    ("GET", "/items/letters", None, Some("LetterIndex")),
    ("GET", "/genres", None, Some("GenreList")),
    ("GET", "/items/latest", None, Some("LatestPage")),
    ("GET", "/items/{id}", None, Some("Item")),
    ("GET", "/items/{id}/similar", None, Some("ItemPage")),
    ("GET", "/items/{id}/next", None, Some("NextEpisode")),
    ("GET", "/items/{id}/extras", None, Some("ExtraList")),
    ("GET", "/items/{id}/photo", None, Some("PhotoInfo")),
    ("GET", "/home", None, Some("Home")),
    ("GET", "/me/home-layout", None, Some("HomeLayout")),
    (
        "PUT",
        "/me/home-layout",
        Some("HomeLayout"),
        Some("HomeLayout"),
    ),
    ("DELETE", "/me/home-layout", None, Some("HomeLayout")),
    ("GET", "/sync", None, Some("SyncPage")),
    ("GET", "/search", None, Some("SearchResults")),
    (
        "PATCH",
        "/user-data/{id}",
        Some("UserDataPatch"),
        Some("UserData"),
    ),
    (
        "POST",
        "/playback/capabilities",
        Some("Capabilities"),
        Some("CapabilitiesId"),
    ),
    (
        "POST",
        "/playback/prepare",
        Some("PrepareRequest"),
        Some("PrepareResponse"),
    ),
    (
        "POST",
        "/playback/plan",
        Some("PlanRequest"),
        Some("PlanResponse"),
    ),
    (
        "POST",
        "/playback/{id}/progress",
        Some("ProgressRequest"),
        None,
    ),
    ("POST", "/playback/{id}/stop", Some("StopRequest"), None),
];

/// Routes that are there and refuse everything until deleting a title is released.
const NOT_RELEASED: &[&str] = &[
    "/items/{id}/delete-offer",
    "/items/{id}/delete-preview",
    "/items/{id}/delete",
];

fn schema_ref(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

fn operation(method: &str, path: &str) -> Value {
    let params: Vec<Value> = path
        .split('/')
        .filter_map(|seg| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .map(|n| {
            json!({"name": n.trim_start_matches('*'), "in": "path", "required": true,
                   "schema": {"type": "string"}})
        })
        .collect();
    let body = BODIES
        .iter()
        .chain(LIVE_BODIES)
        .find(|b| b.0 == method && b.1 == path);
    let mut ok = json!({"description": "OK"});
    if let Some(name) = body.and_then(|b| b.3) {
        ok["content"] = json!({"application/json": {"schema": schema_ref(name)}});
    }
    let mut op = json!({
        "operationId": operation_id(method, path),
        "responses": {
            "200": ok,
            "default": {"description": "Error body {code, message, requestId, number}",
                "content": {"application/json": {"schema": schema_ref("ErrorBody")}}}
        }
    });
    if !engine_requests::RELEASED.delete_title && NOT_RELEASED.contains(&path) {
        op["description"] = json!(
            "Not released yet: this version answers an administrator 400 `delete_locked` and touches nothing. See docs/API.md, \"Delete a title with its files\"."
        );
    }
    if !params.is_empty() {
        op["parameters"] = Value::Array(params);
    }
    if let Some(name) = body.and_then(|b| b.2) {
        op["requestBody"] = json!({"required": true, "content": {"application/json": {"schema": schema_ref(name)}}});
    }
    op
}

fn operation_id(method: &str, path: &str) -> String {
    let mut id = method.to_ascii_lowercase();
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        id.push('_');
        id.extend(seg.chars().filter(char::is_ascii_alphanumeric));
    }
    id
}

/// The whole document: the schemas of the wire types and every registered route.
pub fn document() -> Value {
    let mut api = Doc::openapi();
    api.merge(LiveDoc::openapi());
    let mut doc = serde_json::to_value(api).unwrap_or(Value::Null);
    let mut paths = serde_json::Map::new();
    for (path, methods) in crate::route_table() {
        let mut item = serde_json::Map::new();
        for m in methods {
            item.insert(m.to_ascii_lowercase(), operation(m, path));
        }
        paths.insert(path.to_owned(), Value::Object(item));
    }
    doc["paths"] = Value::Object(paths);
    doc["servers"] = json!([{"url": "/swiftly/v1"}]);
    doc
}

/// `GET /openapi.json`: public documentation, no token (it lists routes and wire shapes only).
pub async fn serve() -> Json<Value> {
    Json(document())
}
