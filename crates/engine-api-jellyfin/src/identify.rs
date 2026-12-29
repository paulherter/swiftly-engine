//! Jellyfin item editing (IDENT-1), answered the way Jellyfin 10.11 does: `POST /Items/{id}`
//! (ItemUpdateController, 204, administrators only) writes the fields the client changed and
//! locks them, `GET /Items/{id}/RemoteImages` and `POST /Items/{id}/RemoteImages/Download`
//! (RemoteImageController) list and take pictures of the provider. A client sends the whole
//! item, so only fields that differ from the stored value count as edited (and are locked).
//! The re-match routes (`/Items/RemoteSearch/*`) live in `handlers.rs`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use engine_core::identity::{EditPerson, ItemEdit};
use serde_json::{Value, json};

use crate::ci::PId;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;

const PROVIDER: &str = "TheMovieDb";

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/items/{id}/remoteimages", &["GET"], get(remote_images)),
        (
            "/items/{id}/remoteimages/providers",
            &["GET"],
            get(providers),
        ),
        (
            "/items/{id}/remoteimages/download",
            &["POST"],
            post(download),
        ),
    ]
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

pub(crate) async fn update(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let v: Value = serde_json::from_slice(&body).map_err(|_| bad_request("body is not JSON"))?;
    let text = |k: &str| field(&v, k).and_then(Value::as_str).map(str::to_owned);
    let genres = field(&v, "Genres").and_then(Value::as_array).map(|a| {
        a.iter()
            .filter_map(|g| g.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    let names = |k: &str| {
        field(&v, k).and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|g| {
                    g.as_str()
                        .or_else(|| field(g, "Name").and_then(Value::as_str))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        })
    };
    // Cast and crew as Jellyfin lists them; types the engine does not keep are left out.
    let people = field(&v, "People").and_then(Value::as_array).map(|a| {
        a.iter()
            .filter_map(|p| {
                let kind = match field(p, "Type")?.as_str()?.to_ascii_lowercase().as_str() {
                    "actor" => "actor",
                    "gueststar" => "guest",
                    "director" => "director",
                    "writer" => "writer",
                    "producer" => "producer",
                    _ => return None,
                };
                Some(EditPerson {
                    name: field(p, "Name")?.as_str()?.to_owned(),
                    kind: kind.to_owned(),
                    role: field(p, "Role")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .filter(|r| !r.is_empty()),
                })
            })
            .collect::<Vec<_>>()
    });
    // `LockedFields` (and `LockData`) name the fields that stay on a refresh; the client's list
    // is the whole truth for the fields Jellyfin knows, the engine's own locks stay.
    let jf_locks = field(&v, "LockedFields").and_then(Value::as_array);
    let lock_all = field(&v, "LockData").and_then(Value::as_bool);
    let edit = ItemEdit {
        studios: names("Studios"),
        tags: names("Tags"),
        official_rating: None,
        people,
        locked: None,
        title: text("Name"),
        sort_title: text("ForcedSortName").filter(|s| !s.trim().is_empty()),
        year: field(&v, "ProductionYear")
            .and_then(Value::as_i64)
            .and_then(|y| i32::try_from(y).ok()),
        overview: text("Overview"),
        genres,
        rating: field(&v, "CommunityRating").and_then(Value::as_f64),
        // Music: the first album artist, the first track artist, the disc and the number.
        album_artist: names("AlbumArtists").and_then(|a| a.into_iter().next()),
        track_artist: names("Artists").and_then(|a| a.into_iter().next()),
        disc: field(&v, "ParentIndexNumber")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0),
        number: field(&v, "IndexNumber")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
    };
    let wanted: Option<Vec<String>> = match (jf_locks, lock_all) {
        (None, None) => None,
        (l, all) => Some(
            l.into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(jf_field)
                .map(str::to_owned)
                .chain(
                    all.unwrap_or(false)
                        .then_some(JF_FIELDS.iter().map(|(_, e)| (*e).to_owned()))
                        .into_iter()
                        .flatten(),
                )
                .collect(),
        ),
    };
    let s = a.session;
    blocking(&st.core, move |c| {
        let mut edit = edit;
        if let Some(mut set) = wanted {
            // Locks Jellyfin has no word for (sort title, year, rating ...) stay as they are.
            let now = c.edit_details(&s, id)?.locked;
            set.extend(
                now.into_iter()
                    .filter(|f| !JF_FIELDS.iter().any(|(_, e)| e == f)),
            );
            edit.locked = Some(set);
        }
        c.edit_item(&s, id, edit, true)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Jellyfin `MetadataField` names and the engine's field names.
const JF_FIELDS: [(&str, &str); 8] = [
    ("Name", "title"),
    ("Overview", "overview"),
    ("Genres", "genres"),
    ("Studios", "studios"),
    ("Cast", "people"),
    ("Tags", "tags"),
    ("Runtime", "runtime_ms"),
    ("OfficialRating", "official_rating"),
];

fn jf_field(n: &str) -> Option<&'static str> {
    JF_FIELDS
        .iter()
        .find(|(j, _)| j.eq_ignore_ascii_case(n))
        .map(|(_, e)| *e)
}

fn image_kind(t: &str) -> Option<&'static str> {
    match t.to_ascii_lowercase().as_str() {
        "primary" => Some("primary"),
        "backdrop" => Some("backdrop"),
        "logo" => Some("logo"),
        _ => None,
    }
}

fn type_name(kind: &str) -> &'static str {
    match kind {
        "backdrop" => "Backdrop",
        "logo" => "Logo",
        _ => "Primary",
    }
}

/// `GET /Items/{id}/RemoteImages?type=&startIndex=&limit=&providerName=`.
async fn remote_images(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let kind = match a.query.get("type") {
        Some(t) => image_kind(t).ok_or_else(|| bad_request("unknown image type"))?,
        None => "primary",
    };
    let provider_ok = a
        .query
        .get("providerName")
        .is_none_or(|p| p.is_empty() || p.eq_ignore_ascii_case(PROVIDER));
    let start = a
        .query
        .get("startIndex")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = a
        .query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    let s = a.session;
    let all = if provider_ok {
        blocking(&st.core, move |c| c.remote_images_of(&s, id, kind)).await?
    } else {
        Vec::new()
    };
    let total = all.len();
    let images: Vec<Value> = all
        .into_iter()
        .skip(start)
        .take(limit)
        .map(|i| {
            json!({
                "ProviderName": PROVIDER,
                "Url": i.url,
                "ThumbnailUrl": i.thumb_url,
                "Height": i.height,
                "Width": i.width,
                "CommunityRating": i.rating,
                "VoteCount": i.votes,
                "Language": i.language,
                "Type": type_name(&i.kind),
                "RatingType": "Score",
            })
        })
        .collect();
    Ok(Json(json!({
        "Images": images,
        "TotalRecordCount": total,
        "Providers": [PROVIDER],
    })))
}

async fn providers(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    // Administrator and visibility check only; the answer does not depend on the item.
    blocking(&st.core, move |c| c.can_identify(&s, id)).await?;
    Ok(Json(json!([{ "Name": PROVIDER }])))
}

/// `POST /Items/{id}/RemoteImages/Download?type=&imageUrl=&providerName=`.
async fn download(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let kind = a
        .query
        .get("type")
        .and_then(image_kind)
        .ok_or_else(|| bad_request("type is required"))?;
    let url = a
        .query
        .get("imageUrl")
        .filter(|u| !u.is_empty() && u.len() <= 512)
        .ok_or_else(|| bad_request("imageUrl is required"))?
        .to_owned();
    let s = a.session;
    blocking(&st.core, move |c| c.set_item_image(&s, id, kind, &url)).await?;
    Ok(StatusCode::NO_CONTENT)
}
