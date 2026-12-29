//! Live TV admin (LIVE-1): add, list, change, refresh and remove tuners (M3U playlists, HDHomeRun) and
//! guide sources (XMLTV). Administrator only. A source is an `http(s)://` address or a file path
//! inside the data folder or a library folder. A new source is read at once, in the background; a
//! changed one is read before it is saved. A web address is shown as its host only (`mask_source`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{get, post, put};
use engine_domain::{EngineError, Id};
use engine_livetv::guard::{Source, is_masked, mask_source, parse_source, path_allowed};
use engine_livetv::{Channel, GuideSource, Health, Tuner, preset};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/admin/livetv", &["GET"], get(overview)),
        (
            "/admin/livetv/tuners",
            &["POST"],
            post(add_tuner).layer(small),
        ),
        (
            "/admin/livetv/tuners/{id}",
            &["PUT", "DELETE"],
            put(change_tuner).delete(remove_tuner).layer(small),
        ),
        (
            "/admin/livetv/tuners/{id}/refresh",
            &["POST"],
            post(refresh_tuner),
        ),
        (
            "/admin/livetv/guides",
            &["POST"],
            post(add_guide).layer(small),
        ),
        (
            "/admin/livetv/guides/{id}",
            &["PUT", "DELETE"],
            put(change_guide).delete(remove_guide).layer(small),
        ),
        (
            "/admin/livetv/guides/{id}/refresh",
            &["POST"],
            post(refresh_guide),
        ),
        (
            "/admin/livetv/presets/{id}",
            &["PUT"],
            put(set_preset).layer(small),
        ),
    ]
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn tuner_json(t: &Tuner) -> Value {
    json!({
        "id": t.id, "name": t.name, "source": mask_source(&t.source),
        "allowPrivateStreams": t.allow_private,
        "refreshMinutes": t.refresh_minutes, "lastOk": t.last_ok, "lastError": t.last_error,
        "channels": t.channel_count, "preset": t.preset,
    })
}

/// How the channels of one tuner answered their last check, with the server's own notes
/// ("Sender antwortet nicht", "nur in Deutschland"). Nothing is decided by the page.
fn health_json(tuner: Id, channels: &[Channel]) -> Value {
    let mine: Vec<&Channel> = channels.iter().filter(|c| c.tuner == tuner).collect();
    let count = |f: &dyn Fn(&Channel) -> bool| mine.iter().filter(|c| f(c)).count();
    let notes: Vec<Value> = mine
        .iter()
        .filter_map(|c| {
            c.note()
                .map(|n| json!({"name": c.name, "note": n, "health": c.health.as_str()}))
        })
        .collect();
    json!({
        "ok": count(&|c| c.health == Health::Ok && !c.geo_de),
        "dead": count(&|c| c.health == Health::Dead),
        "geo": count(&|c| c.health != Health::Dead && (c.health == Health::Geo || c.geo_de)),
        "unknown": count(&|c| c.health == Health::Unknown && !c.geo_de),
        "checkedAt": mine.iter().filter_map(|c| c.health_at).max(),
        "notes": notes,
    })
}

fn guide_json(g: &GuideSource) -> Value {
    json!({
        "id": g.id, "name": g.name, "source": mask_source(&g.source),
        "refreshMinutes": g.refresh_minutes,
        "lastOk": g.last_ok, "lastError": g.last_error, "programs": g.program_count,
        "preset": g.preset, "fallbackOf": g.fallback_of, "position": g.position,
        "minChannels": g.min_channels,
    })
}

fn preset_json(p: &preset::Preset, tuners: &[Tuner], guides: &[GuideSource]) -> Value {
    let on = tuners.iter().find(|t| t.preset.as_deref() == Some(&p.id));
    let guide: Vec<&GuideSource> = guides
        .iter()
        .filter(|g| g.preset.as_deref() == Some(&p.id))
        .collect();
    json!({
        "id": p.id, "name": p.name, "enabled": on.is_some(),
        "channels": p.channels.len(), "guideSources": p.guides.len(),
        "tunerId": on.map(|t| t.id),
        "guideIds": guide.iter().map(|g| g.id).collect::<Vec<_>>(),
        "lastOk": on.and_then(|t| t.last_ok), "lastError": on.and_then(|t| t.last_error.clone()),
    })
}

async fn overview(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let store = c.livetv_store()?;
        let (t, g, ch) = (store.tuners()?, store.guides()?, store.channels()?);
        Ok(json!({
            "tuners": t
                .iter()
                .map(|x| {
                    let mut v = tuner_json(x);
                    v["health"] = health_json(x.id, &ch);
                    v
                })
                .collect::<Vec<_>>(),
            "guides": g.iter().map(guide_json).collect::<Vec<_>>(),
            "openStreams": c.live_viewers(),
            "presets": preset::all().iter().map(|p| preset_json(p, &t, &g)).collect::<Vec<_>>(),
        }))
    })
    .await?;
    Ok(Json(v))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSource {
    name: String,
    source: String,
    #[serde(default)]
    allow_private_streams: bool,
    refresh_minutes: Option<i64>,
    /// Guides only: this guide stands in for that primary guide (tried when the primary gives
    /// nothing usable).
    fallback_of: Option<Id>,
    /// Guides only: fewer channels than this make the guide unusable (default 1).
    min_channels: Option<i64>,
}

/// Checks a typed source: an address, or a file inside the allowed folders.
fn check_source(c: &engine_core::Core, text: &str) -> engine_domain::Result<String> {
    // An HDHomeRun is typed as `hdhomerun:<host>`; no playlist, its channels come from the device.
    if engine_livetv::hdhomerun::is_source(text) {
        return engine_livetv::hdhomerun::parse_address(text)
            .map(|b| engine_livetv::hdhomerun::source_of(&b))
            .map_err(|m| EngineError::invalid("source", &m));
    }
    match parse_source(text).map_err(|m| EngineError::invalid("source", &m))? {
        Source::Url(u) => Ok(u.to_string()),
        Source::File(p) => path_allowed(&p, &c.livetv_file_roots())
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|m| EngineError::invalid("source", &m)),
    }
}

fn clean_name(n: &str) -> Result<String, ApiError> {
    let n = n.trim();
    if n.is_empty() || n.chars().count() > 120 {
        return Err(invalid("a name of 1 to 120 characters is needed"));
    }
    Ok(n.to_owned())
}

fn minutes(m: Option<i64>, default: i64) -> Result<i64, ApiError> {
    match m {
        None => Ok(default),
        Some(v) if (15..=7 * 24 * 60).contains(&v) => Ok(v),
        _ => Err(invalid("the refresh time is 15 minutes to 7 days")),
    }
}

async fn add_tuner(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<NewSource>,
) -> Result<Json<Value>, ApiError> {
    let name = clean_name(&b.name)?;
    let every = minutes(b.refresh_minutes, 720)?;
    let s = a.session;
    let t = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let source = check_source(c, &b.source)?;
        let store = c.livetv_store()?;
        // The same HDHomeRun typed twice is the same tuner.
        if engine_livetv::hdhomerun::is_source(&source)
            && let Some(old) = store.tuners()?.into_iter().find(|t| t.source == source)
        {
            return Ok(old);
        }
        let t = Tuner {
            id: new_id(),
            name,
            source,
            allow_private: b.allow_private_streams,
            allow_overlay: false,
            refresh_minutes: every,
            last_ok: None,
            last_error: None,
            channel_count: 0,
            preset: None,
        };
        store.add_tuner(t.clone())?;
        Ok(t)
    })
    .await?;
    spawn_refresh(&st, t.id, true);
    Ok(Json(tuner_json(&t)))
}

async fn add_guide(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<NewSource>,
) -> Result<Json<Value>, ApiError> {
    let name = clean_name(&b.name)?;
    let every = minutes(b.refresh_minutes, 360)?;
    let s = a.session;
    let g = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let source = check_source(c, &b.source)?;
        let store = c.livetv_store()?;
        let min_channels = b.min_channels.unwrap_or(1);
        if !(1..=100_000).contains(&min_channels) {
            return Err(EngineError::invalid("minChannels", "1 to 100000"));
        }
        let (fallback_of, position) = match b.fallback_of {
            None => (None, 0),
            Some(p) => {
                let all = store.guides()?;
                let primary = all
                    .iter()
                    .find(|g| g.id == p)
                    .ok_or(EngineError::NotFound)?;
                if primary.fallback_of.is_some() {
                    return Err(EngineError::invalid(
                        "fallbackOf",
                        "a fallback needs a primary guide, not another fallback",
                    ));
                }
                let n = all.iter().filter(|g| g.fallback_of == Some(p)).count();
                (Some(p), i64::try_from(n).unwrap_or(0) + 1)
            }
        };
        let g = GuideSource {
            id: new_id(),
            name,
            source,
            refresh_minutes: every,
            last_ok: None,
            last_error: None,
            program_count: 0,
            preset: None,
            fallback_of,
            position,
            min_channels,
        };
        store.add_guide(g.clone())?;
        Ok(g)
    })
    .await?;
    spawn_refresh(&st, g.id, false);
    Ok(Json(guide_json(&g)))
}

#[derive(Deserialize)]
struct SourceChange {
    name: String,
    /// Left out, or as `GET /admin/livetv` shows it: the address stays.
    source: Option<String>,
}

/// The address a change brings; `None` = the stored one stays.
fn new_source(
    c: &engine_core::Core,
    typed: Option<&str>,
    old: &str,
) -> engine_domain::Result<Option<String>> {
    let Some(typed) = typed.map(str::trim) else {
        return Ok(None);
    };
    if typed == mask_source(old) {
        return Ok(None);
    }
    if is_masked(typed) {
        return Err(EngineError::invalid(
            "source",
            "the whole address is needed, not the shortened one",
        ));
    }
    Ok(Some(check_source(c, typed)?).filter(|s| s != old))
}

fn no_preset(preset: Option<&String>) -> engine_domain::Result<()> {
    match preset {
        None => Ok(()),
        Some(_) => Err(EngineError::invalid(
            "id",
            "a built-in list is only switched on and off",
        )),
    }
}

/// Saves a change to the end, also when the page that asked for it is closed meanwhile.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = engine_domain::Result<T>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(work)
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

/// `PUT /admin/livetv/tuners/{id}`: another name, another address, or both. The answer comes once the
/// new address was read; when that fails (400 with the reason) nothing has changed.
async fn change_tuner(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<SourceChange>,
) -> Result<Json<Value>, ApiError> {
    let name = clean_name(&b.name)?;
    let s = a.session;
    let (store, source, roots) = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let store = c.livetv_store()?;
        let all = store.tuners()?;
        let old = all
            .iter()
            .find(|t| t.id == id)
            .ok_or(EngineError::NotFound)?;
        no_preset(old.preset.as_ref())?;
        let source = new_source(c, b.source.as_deref(), &old.source)?;
        if let Some(new) = &source
            && engine_livetv::hdhomerun::is_source(new)
            && all.iter().any(|t| t.source == *new)
        {
            return Err(EngineError::invalid(
                "source",
                "this tuner is there already",
            ));
        }
        Ok((Arc::clone(store), source, c.livetv_file_roots()))
    })
    .await?;
    let t = to_the_end(async move {
        engine_livetv::refresh::change_tuner(&store, id, name, source, &roots, now_ms()).await?;
        tokio::task::spawn_blocking(move || store.tuner(id))
            .await
            .map_err(|_| EngineError::Io("task failed".into()))?
    })
    .await?
    .ok_or(EngineError::NotFound)?;
    Ok(Json(tuner_json(&t)))
}

/// `PUT /admin/livetv/guides/{id}`, like `change_tuner`. The new address needs a usable programme.
async fn change_guide(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<SourceChange>,
) -> Result<Json<Value>, ApiError> {
    let name = clean_name(&b.name)?;
    let s = a.session;
    let (store, source, roots) = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let store = c.livetv_store()?;
        let old = store.guide(id)?.ok_or(EngineError::NotFound)?;
        no_preset(old.preset.as_ref())?;
        let source = new_source(c, b.source.as_deref(), &old.source)?;
        Ok((Arc::clone(store), source, c.livetv_file_roots()))
    })
    .await?;
    let again = st.clone();
    let g = to_the_end(async move {
        if engine_livetv::refresh::change_guide(&store, id, name, source, &roots, now_ms()).await? {
            spawn_refresh(&again, id, false);
        }
        tokio::task::spawn_blocking(move || store.guide(id))
            .await
            .map_err(|_| EngineError::Io("task failed".into()))?
    })
    .await?
    .ok_or(EngineError::NotFound)?;
    Ok(Json(guide_json(&g)))
}

fn new_id() -> Id {
    let mut b = [0u8; 16];
    rand::Rng::fill(&mut rand::rng(), &mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Id::from_bytes(b)
}

/// Reads one source in the background; the result (time or error) lands in its row.
fn spawn_refresh(st: &V1State, id: Id, tuner: bool) {
    let core = st.core.clone();
    tokio::spawn(async move {
        let Ok(store) = core.livetv_store().cloned() else {
            return;
        };
        let roots = core.livetv_file_roots();
        let r = if tuner {
            engine_livetv::refresh::refresh_tuner(&store, id, &roots, now_ms()).await
        } else {
            engine_livetv::refresh::refresh_guide_auto(&store, id, &roots, now_ms()).await
        };
        if let Err(e) = r {
            tracing::warn!("live tv source failed: {e}");
        }
    });
}

async fn remove_tuner(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.livetv_store()?.remove_tuner(id)
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}

async fn remove_guide(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.livetv_store()?.remove_guide(id)
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}

async fn refresh_tuner(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.livetv_store()?
            .tuner(id)?
            .map(|_| ())
            .ok_or(EngineError::NotFound)
    })
    .await?;
    spawn_refresh(&st, id, true);
    Ok(Json(json!({"started": true})))
}

async fn refresh_guide(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.livetv_store()?
            .guide(id)?
            .map(|_| ())
            .ok_or(EngineError::NotFound)
    })
    .await?;
    spawn_refresh(&st, id, false);
    Ok(Json(json!({"started": true})))
}

/// The name of a built-in list (a word from a fixed set, never a file name).
#[derive(Deserialize)]
#[serde(transparent)]
struct PresetId(String);

#[derive(Deserialize)]
struct PresetSwitch {
    enabled: bool,
}

/// Switches a built-in channel list on or off. On: one tuner (the list) and its guide sources
/// (the first is the primary, the others its fallbacks) are made and read in the background; it
/// does nothing when it is on already. Off: the tuner and the guides of that preset are removed.
async fn set_preset(
    State(st): State<V1State>,
    a: Authed,
    V1Path(PresetId(id)): V1Path<PresetId>,
    V1Json(b): V1Json<PresetSwitch>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let made = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let p = preset::get(&id).ok_or(EngineError::NotFound)?;
        let store = c.livetv_store()?;
        let (tuners, guides) = (store.tuners()?, store.guides()?);
        if !b.enabled {
            for t in tuners.iter().filter(|t| t.preset.as_deref() == Some(&p.id)) {
                store.remove_tuner(t.id)?;
            }
            // Removing a primary removes its fallbacks too, so a missing one is fine.
            for g in guides.iter().filter(|g| g.preset.as_deref() == Some(&p.id)) {
                match store.remove_guide(g.id) {
                    Ok(()) | Err(EngineError::NotFound) => {}
                    Err(e) => return Err(e),
                }
            }
            return Ok((false, None, None));
        }
        let made = preset::enable(store.as_ref(), p, &new_id)?;
        Ok((
            true,
            made.map(|m| m.tuner),
            made.and_then(|m| m.primary_guide),
        ))
    })
    .await?;
    if let (_, Some(t), g) = made {
        spawn_refresh(&st, t, true);
        if let Some(g) = g {
            spawn_refresh(&st, g, false);
        }
    }
    Ok(Json(json!({"enabled": made.0})))
}
