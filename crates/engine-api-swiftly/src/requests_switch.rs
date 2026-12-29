//! `GET|PATCH /admin/requests`: the admin switch for requests ("Anfragen"), plus the gate that
//! makes every request route answer "not found" while requests are off.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use engine_api_seerr::{SeerrLink, own_parts};
use engine_core::requests_switch::{Missing, RequestSource, RequestsView, Sources};
use engine_requests::Requests;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, TmdbKeyStore, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/requests",
        &["GET", "PATCH"],
        axum::routing::get(show)
            .patch(patch)
            .layer(DefaultBodyLimit::max(1024)),
    )]
}

/// Marker layer the server adds while a Seerr proxy is on (`SWIFTLY_SEERR_URL` or the saved link).
#[derive(Clone, Copy)]
pub struct SeerrProxyOn;

type Svc = Option<Extension<Requests>>;
type Proxy = Option<Extension<SeerrProxyOn>>;
type Link = Option<Extension<SeerrLink>>;

/// Adds the per-call Seerr extensions from the live link, so the switch takes effect without a
/// restart: `SeerrProxyOn` and the `Upstream` are there exactly while the link holds a proxy.
pub async fn inject_link(
    Extension(link): Extension<SeerrLink>,
    mut req: Request,
    next: Next,
) -> Response {
    if let Some(up) = link.get() {
        req.extensions_mut().insert(SeerrProxyOn);
        req.extensions_mut().insert(up);
    }
    next.run(req).await
}

/// Every way requests can be connected, read now (a Radarr added later counts at once).
pub(crate) async fn sources(st: &V1State, svc: Svc, proxy: Proxy) -> Sources {
    let has_proxy = proxy.is_some();
    let svc = svc.map(|Extension(s)| s);
    blocking(&st.core, move |c| {
        let own = svc.as_ref().map(own_parts).unwrap_or_default();
        Ok(c.request_sources(has_proxy, own))
    })
    .await
    .unwrap_or_default()
}

/// Paths (relative to the mount) that belong to requests and vanish while they are off.
pub(crate) fn is_request_path(path: &str) -> bool {
    path == "/requests"
        || path.starts_with("/requests/")
        || path == "/discover"
        || path.starts_with("/discover/")
}

/// Where the saved TMDB key and the built-in one stand; absent in a test rig.
type KeyStore = Option<Extension<Arc<dyn TmdbKeyStore>>>;

/// What to say about the title search beyond "no key at all". `None`: nothing to say.
fn search_name(missing: bool, own: bool, built_in: bool, refused: bool) -> Option<&'static str> {
    match (missing, own, built_in) {
        // The key is there and waits for the next start.
        (true, true, _) | (true, _, true) => Some("tmdbRestart"),
        (true, false, false) => Some(Missing::Search.as_str()),
        // Only an own key is the admin's to put right; without it the built-in one is next.
        (false, true, true) if refused => Some("tmdbOwnRefused"),
        (false, true, false) if refused => Some("tmdbRefused"),
        (false, ..) => None,
    }
}

/// The names under `missing` of the admin page.
async fn missing_names(
    st: &V1State,
    v: &RequestsView,
    keys: Option<Arc<dyn TmdbKeyStore>>,
) -> Vec<&'static str> {
    let (search, rest): (Vec<_>, Vec<_>) = v.missing.iter().partition(|m| **m == Missing::Search);
    let mut names: Vec<_> = rest.into_iter().map(|m: &Missing| m.as_str()).collect();
    if v.source != RequestSource::Builtin {
        return names;
    }
    let (own, built_in) = match keys {
        Some(k) => tokio::task::spawn_blocking(move || (k.is_set().unwrap_or(false), k.built_in()))
            .await
            .unwrap_or_default(),
        None => (false, false),
    };
    let refused = st.health.tmdb_key_refused();
    names.extend(search_name(!search.is_empty(), own, built_in, refused));
    names
}

fn view_json(v: &RequestsView, missing: &[&str]) -> Value {
    json!({"missing": missing, "source": v.source.as_str(), "enabled": v.enabled, "connected": v.connected, "requestsEnabled": v.effective(),
    "sources": [
        {"id": "seerr", "label": "Seerr"},
        {"id": "builtin", "label": "Swiftly Wish", "subtitle": "Seerr alternative"},
        {"id": "off", "label": "Off"},
    ]})
}

async fn show(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    proxy: Proxy,
    keys: KeyStore,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let src = sources(&st, svc, proxy).await;
    let v = blocking(&st.core, move |c| c.requests_view(&s, src)).await?;
    let missing = missing_names(&st, &v, keys.map(|Extension(k)| k)).await;
    Ok(Json(view_json(&v, &missing)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    /// The old on/off switch (kept for the apps that know it).
    enabled: Option<bool>,
    /// `seerr`, `builtin` or `off`.
    source: Option<String>,
}

async fn patch(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    proxy: Proxy,
    link: Link,
    keys: KeyStore,
    V1Json(b): V1Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let svc = svc.map(|Extension(s)| s);
    let link = link.map(|Extension(l)| l);
    // Without a live link (a test rig, an old build) the marker layer says what is on.
    let fixed_proxy = proxy.is_some();
    let v = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let own = svc.as_ref().map(own_parts).unwrap_or_default();
        let source = match (b.source.as_deref(), b.enabled) {
            (Some(t), _) => Some(RequestSource::parse(t).ok_or_else(|| {
                engine_domain::EngineError::invalid("source", "seerr, builtin or off")
            })?),
            (None, Some(_)) => None,
            (None, None) => {
                return Err(engine_domain::EngineError::invalid(
                    "source",
                    "send a source",
                ));
            }
        };
        let before = c.requests_source_chosen();
        let live = |l: &Option<SeerrLink>| l.as_ref().map_or(fixed_proxy, |l| l.get().is_some());
        match source {
            Some(src) => c.set_requests_source(&s, Some(src))?,
            None => {
                let on = b.enabled.unwrap_or(true);
                c.set_requests_enabled(&s, on, c.request_sources(live(&link), own))?;
            }
        }
        // The proxy follows the setting now, not at the next start.
        let proxy_on = link.as_ref().map_or(fixed_proxy, SeerrLink::rebuild);
        if source == Some(RequestSource::Seerr) && !proxy_on {
            // No usable Seerr: put everything back as it was.
            match before {
                Some(v) => c.set_requests_source(&s, Some(v))?,
                None => c.set_requests_source(&s, None)?,
            }
            if let Some(l) = &link {
                l.rebuild();
            }
            return Err(engine_domain::EngineError::invalid(
                "source",
                "no Seerr is connected",
            ));
        }
        c.requests_view(&s, c.request_sources(proxy_on, own))
    })
    .await?;
    let missing = missing_names(&st, &v, keys.map(|Extension(k)| k)).await;
    Ok(Json(view_json(&v, &missing)))
}

/// Route layer on the request routes: not found while requests are off. With only a part missing
/// they answer: people keep the list of what they asked for while an admin puts it right.
pub(crate) async fn gate(State(st): State<V1State>, req: Request, next: Next) -> Response {
    let on = blocking(&st.core, |c| Ok(c.requests_switch_on()))
        .await
        .unwrap_or(false);
    if on {
        next.run(req).await
    } else {
        ApiError(engine_domain::EngineError::NotFound).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::search_name;

    /// The built-in key is the normal case: nobody is asked for a key while the server has one.
    #[test]
    fn a_tmdb_key_is_asked_for_only_when_the_server_has_none() {
        // (the search is missing, own key saved, built-in key, TMDB refuses the key)
        for (state, want) in [
            ((false, false, true, false), None),
            ((false, true, true, false), None),
            ((true, false, false, false), Some("tmdb")),
            // Saved while the server runs without one: it counts from the next start.
            ((true, true, false, false), Some("tmdbRestart")),
            // An own key that TMDB refuses is its own case, not a missing one.
            ((false, true, true, true), Some("tmdbOwnRefused")),
            ((false, true, false, true), Some("tmdbRefused")),
            // The release's own key is nothing an admin can put right.
            ((false, false, true, true), None),
        ] {
            let (missing, own, built_in, refused) = state;
            assert_eq!(
                search_name(missing, own, built_in, refused),
                want,
                "{state:?}"
            );
        }
    }
}
