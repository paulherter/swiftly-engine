//! Built-in channel lists ("presets"). The playlist and its per-channel facts are embedded in the
//! binary (`presets/<id>.m3u` and `.toml`), so a preset works offline and every engine version
//! brings its current state. A preset tuner has the source `preset:<id>`; it is read from here,
//! never fetched. The user cannot edit a preset; the admin only switches it on or off.

use std::sync::OnceLock;

use engine_domain::Id;
use serde::Deserialize;

use crate::store::{GuideSource, LiveTvStore, Tuner};

/// The German public broadcasters.
pub const OEFFIS: &str = "oeffentlich-rechtlich";
pub const SOURCE_PREFIX: &str = "preset:";

const OEFFIS_M3U: &str = include_str!("../presets/oeffentlich-rechtlich.m3u");
const OEFFIS_TOML: &str = include_str!("../presets/oeffentlich-rechtlich.toml");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresetGuide {
    pub name: String,
    pub url: String,
    #[serde(default = "one")]
    pub min_channels: i64,
}

fn one() -> i64 {
    1
}

/// What the playlist does not say: the broadcaster's page, Germany-only, when it was checked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresetChannel {
    pub name: String,
    pub tvg_id: String,
    pub group: String,
    pub url: String,
    pub page: String,
    pub geo_de: bool,
    pub checked: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Meta {
    id: String,
    name: String,
    #[serde(default, rename = "guide")]
    guides: Vec<PresetGuide>,
    #[serde(default, rename = "channel")]
    channels: Vec<PresetChannel>,
}

#[derive(Debug, Clone)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub m3u: &'static str,
    /// In order: the first is the primary, the others are fallbacks.
    pub guides: Vec<PresetGuide>,
    pub channels: Vec<PresetChannel>,
}

fn build(m3u: &'static str, toml_text: &str) -> Result<Preset, String> {
    let m: Meta = toml::from_str(toml_text).map_err(|e| e.to_string())?;
    Ok(Preset {
        id: m.id,
        name: m.name,
        m3u,
        guides: m.guides,
        channels: m.channels,
    })
}

/// Every built-in preset. A preset that does not parse is a build error found by the tests.
pub fn all() -> &'static [Preset] {
    static ALL: OnceLock<Vec<Preset>> = OnceLock::new();
    ALL.get_or_init(|| {
        [(OEFFIS_M3U, OEFFIS_TOML)]
            .into_iter()
            .filter_map(|(m, t)| build(m, t).ok())
            .collect()
    })
}

pub fn get(id: &str) -> Option<&'static Preset> {
    all().iter().find(|p| p.id == id)
}

/// What switching a preset on made (rows that must be read now).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switched {
    pub tuner: Id,
    /// The first guide source (the primary); its fallbacks come after it.
    pub primary_guide: Option<Id>,
}

/// Switches a preset on: one tuner (the list) and its guide sources (the first is the primary, the
/// others its fallbacks). `None` when it is on already (nothing is changed). The one place that
/// makes these rows, for the admin route and for `SWIFTLY_LIVETV_PRESETS`.
pub fn enable(
    store: &dyn LiveTvStore,
    p: &Preset,
    new_id: &dyn Fn() -> Id,
) -> engine_domain::Result<Option<Switched>> {
    if store
        .tuners()?
        .iter()
        .any(|t| t.preset.as_deref() == Some(&p.id))
    {
        return Ok(None);
    }
    let tuner = Tuner {
        id: new_id(),
        name: p.name.clone(),
        source: source_of(&p.id),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: Some(p.id.clone()),
    };
    store.add_tuner(tuner.clone())?;
    let mut primary: Option<Id> = None;
    for (i, pg) in p.guides.iter().enumerate() {
        let g = GuideSource {
            id: new_id(),
            name: pg.name.clone(),
            source: pg.url.clone(),
            refresh_minutes: 360,
            last_ok: None,
            last_error: None,
            program_count: 0,
            preset: Some(p.id.clone()),
            fallback_of: primary,
            position: i64::try_from(i).unwrap_or(0),
            min_channels: pg.min_channels,
        };
        store.add_guide(g.clone())?;
        primary.get_or_insert(g.id);
    }
    Ok(Some(Switched {
        tuner: tuner.id,
        primary_guide: primary,
    }))
}

/// The tuner source text of a preset.
pub fn source_of(id: &str) -> String {
    format!("{SOURCE_PREFIX}{id}")
}

/// `preset:<id>` gives `<id>` (for any id, known or not).
pub fn id_of_source(source: &str) -> Option<&str> {
    source.trim().strip_prefix(SOURCE_PREFIX)
}

/// Checks a preset's two files against each other (used by the tests and the build check).
pub fn consistency(m3u: &str, toml_text: &str) -> Result<(), String> {
    let p = build(Box::leak(m3u.to_owned().into_boxed_str()), toml_text)?;
    let entries = crate::m3u::parse_m3u(m3u);
    if entries.len() != p.channels.len() {
        return Err("playlist and facts differ in length".into());
    }
    for (e, c) in entries.iter().zip(&p.channels) {
        if e.url != c.url || e.name != c.name || e.tvg_id.clone().unwrap_or_default() != c.tvg_id {
            return Err(format!("playlist and facts differ at {}", c.name));
        }
    }
    Ok(())
}
