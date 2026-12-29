//! Start-up half of the hidden "Advanced" switch: asks the stores whether the install already
//! uses a hidden feature, so `Core::init_advanced` keeps it on (an upgrade never takes it away).

use engine_core::Core;
use engine_core::advanced::AdvancedProbe;
use engine_db::Store;
use engine_domain::{OptimizedRepo, ScrobbleRepo, UserRepo};

/// What the stores hold. A failing read counts as "not used": it never blocks the start.
pub fn probe(store: &Store, presets_on: bool) -> AdvancedProbe {
    let users = UserRepo::list(store).unwrap_or_default();
    AdvancedProbe {
        scrobbling: users
            .iter()
            .any(|u| ScrobbleRepo::scrobble_accounts(store, u.id).is_ok_and(|a| !a.is_empty())),
        optimized: OptimizedRepo::list(store).is_ok_and(|v| !v.is_empty()),
        channel_packs: presets_on,
    }
}

/// Call once at start, after the stores are wired.
pub fn init(core: &Core, store: &Store, presets_on: bool) {
    match core.init_advanced(probe(store, presets_on)) {
        Ok(kept) if !kept.is_empty() => tracing::info!(
            features = %kept.iter().map(|f| f.name()).collect::<Vec<_>>().join(","),
            "this install already used hidden features: they stay on"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "could not record the hidden features in use"),
    }
}
