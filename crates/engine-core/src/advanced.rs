//! The switch that used to hide settings in the beta.
//!
//! Nearly everything it hid is there for everyone now ([`SHOWN`]). Books and photos, the clean-up of requests and
//! deleting files are not finished. Each is a [`Feature`]. A feature is *on* when the admin turned
//! on `advanced.features` (one setting, admin only, never listed on a settings page), or when the
//! install already used it before the switch existed (`advanced.keep`, written once by
//! [`Core::init_advanced`]). While a feature is off its admin page is not shown and its admin
//! routes answer 404; the code, the data and what is already switched on keep running.

use std::collections::BTreeSet;

use engine_domain::{EngineError, LibraryKind, Result};
use serde_json::Value;

use crate::Core;
use crate::session::Session;
use crate::settings::Key;

/// Whether this version may delete files of the library at all. Fixed in code: no setting, no stored right, no kept
/// feature and no API key opens it.
pub const DELETE_FILES_RELEASED: bool = false;

/// Features that were hidden once and are there for everyone now. Their name stays in the list of `/system` and in what an
/// older install kept.
const SHOWN: &[Feature] = &[
    Feature::Scrobbling,
    Feature::Optimized,
    Feature::ChannelPacks,
    Feature::WishOverrides,
    Feature::Hooks,
    Feature::ConvertLimits,
    Feature::MetadataLocale,
];

/// One group of settings and routes the beta hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    /// Links to Last.fm, ListenBrainz and Simkl; always shown, see [`SHOWN`].
    Scrobbling,
    /// Smaller copies made ahead ("optimized versions"); always shown, see [`SHOWN`].
    Optimized,
    /// Books, audiobooks and photo libraries.
    Books,
    /// Channel packs (the built-in public-broadcaster lists).
    ChannelPacks,
    /// Wish: delete after watching, delete a title with its files.
    WishCleanup,
    /// Wish: override rules and the automatic request.
    WishOverrides,
    /// Webhooks in and out, scheduled calls.
    Hooks,
    /// Deleting library files through the Jellyfin `DELETE /Items`.
    DeleteFiles,
    /// The explicit video conversion limits (most at once, per person, free space, HEVC). Without
    /// it they follow the hardware by themselves.
    ConvertLimits,
    /// The metadata language and country. Without it they follow the server's time zone.
    MetadataLocale,
}

impl Feature {
    pub const ALL: &'static [Feature] = &[
        Feature::Scrobbling,
        Feature::Optimized,
        Feature::Books,
        Feature::ChannelPacks,
        Feature::WishCleanup,
        Feature::WishOverrides,
        Feature::Hooks,
        Feature::DeleteFiles,
        Feature::ConvertLimits,
        Feature::MetadataLocale,
    ];

    /// The name in `advanced.keep` and in `GET /system` `features`.
    pub const fn name(self) -> &'static str {
        match self {
            Feature::Scrobbling => "scrobbling",
            Feature::Optimized => "optimized-versions",
            Feature::Books => "books",
            Feature::ChannelPacks => "channel-packs",
            Feature::WishCleanup => "wish-cleanup",
            Feature::WishOverrides => "wish-overrides",
            Feature::Hooks => "hooks",
            Feature::DeleteFiles => "delete-files",
            Feature::ConvertLimits => "convert-limits",
            Feature::MetadataLocale => "metadata-locale",
        }
    }

    pub fn from_name(n: &str) -> Option<Feature> {
        // The packs were switched together with the own channels (removed): that name still counts.
        let n = if n == "own-channels" {
            "channel-packs"
        } else {
            n
        };
        Feature::ALL.iter().copied().find(|f| f.name() == n)
    }
}

/// What only the server's own stores can tell (the core has no handle on them): whether the
/// install already holds such data.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdvancedProbe {
    pub scrobbling: bool,
    pub optimized: bool,
    pub channel_packs: bool,
}

fn filled(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

impl Core {
    /// The hidden switch itself.
    pub fn advanced_on(&self) -> bool {
        self.settings()
            .get_bool(Key::AdvancedFeatures)
            .unwrap_or(false)
    }

    fn kept(&self) -> BTreeSet<Feature> {
        self.settings()
            .get_string(Key::AdvancedKeep)
            .unwrap_or_default()
            .split(',')
            .filter_map(|n| Feature::from_name(n.trim()))
            .collect()
    }

    /// Whether the admin page and the admin routes of `f` are shown.
    pub fn feature_on(&self, f: Feature) -> bool {
        self.has(f) && (SHOWN.contains(&f) || self.advanced_on() || self.kept().contains(&f))
    }

    /// Whether this version has `f` at all.
    fn has(&self, f: Feature) -> bool {
        f != Feature::DeleteFiles || self.inner.delete_files_released
    }

    /// Every feature that is on right now (two reads, whatever the count).
    pub fn features_on(&self) -> Vec<Feature> {
        if self.advanced_on() {
            return Feature::ALL
                .iter()
                .copied()
                .filter(|f| self.has(*f))
                .collect();
        }
        let mut on = self.kept();
        on.extend(SHOWN);
        on.into_iter().filter(|f| self.has(*f)).collect()
    }

    /// Administrators only: the one switch that brings every hidden feature back.
    pub fn set_advanced(&self, s: &Session, on: bool) -> Result<()> {
        self.require_admin(s)?;
        self.settings()
            .set_bool(Key::AdvancedFeatures, on, self.now())
    }

    /// Call once at start (after the stores are wired). The first run on an install records which
    /// hidden features it already uses and keeps those on; later runs change nothing. A fresh
    /// install records an empty list. Returns the features kept by this call.
    pub fn init_advanced(&self, probe: AdvancedProbe) -> Result<Vec<Feature>> {
        let repo = &self.r().settings;
        if repo.get(Key::AdvancedKeep.name())?.is_some() {
            return Ok(Vec::new());
        }
        let rows: std::collections::HashMap<String, Value> = repo.list()?.into_iter().collect();
        let on = |k: Key| rows.get(k.name()).and_then(Value::as_bool).unwrap_or(false);
        let has = |k: &str| rows.get(k).is_some_and(filled);
        let with_prefix = |p: &str| rows.iter().any(|(k, v)| k.starts_with(p) && filled(v));
        let mut keep: BTreeSet<Feature> = BTreeSet::new();
        let mut add = |f: Feature, used: bool| {
            if used {
                keep.insert(f);
            }
        };
        add(
            Feature::Scrobbling,
            probe.scrobbling || with_prefix("scrobble."),
        );
        add(
            Feature::Optimized,
            probe.optimized || on(Key::OptimizeEnabled),
        );
        let libs = self.r().libraries.list()?;
        add(
            Feature::Books,
            libs.iter()
                .any(|l| matches!(l.kind, LibraryKind::Books | LibraryKind::Photos)),
        );
        add(Feature::ChannelPacks, probe.channel_packs);
        add(Feature::WishCleanup, has("requests.cleanup"));
        add(
            Feature::WishOverrides,
            has("requests.overrides") || with_prefix("requests.auto_off."),
        );
        add(
            Feature::Hooks,
            has("hooks.inbound") || has("hooks.scheduled"),
        );
        add(
            Feature::DeleteFiles,
            self.r().users.list()?.iter().any(|u| {
                u.policy.enable_content_deletion
                    || !u.policy.enable_content_deletion_from_folders.is_empty()
            }),
        );
        // Optimized versions used to be on by default; an install that has copies keeps them on
        // even though the default is now off.
        if keep.contains(&Feature::Optimized) && !rows.contains_key(Key::OptimizeEnabled.name()) {
            self.settings()
                .set_bool(Key::OptimizeEnabled, true, self.now())?;
        }
        let text = keep.iter().map(|f| f.name()).collect::<Vec<_>>().join(",");
        // An empty list still needs a row, so the next start does not look again.
        repo.set(Key::AdvancedKeep.name(), Value::String(text), self.now())?;
        Ok(keep.into_iter().collect())
    }

    /// Adds `f` to the features an install keeps on (no-op when it is already there).
    pub(crate) fn keep_feature(&self, f: Feature) -> Result<()> {
        let mut kept = self.kept();
        if !kept.insert(f) {
            return Ok(());
        }
        let text = kept.iter().map(|f| f.name()).collect::<Vec<_>>().join(",");
        self.settings()
            .set_string(Key::AdvancedKeep, &text, self.now())
    }

    /// `NotFound` unless `f` is on (the answer of a route that does not exist).
    pub fn require_feature(&self, f: Feature) -> Result<()> {
        if self.feature_on(f) {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{CoreConfig, Repos};
    use engine_domain::{LibraryRepo, NewLibrary, SettingRepo};
    use engine_testkit::FakeRepos;
    use serde_json::json;

    fn core() -> (FakeRepos, Core) {
        let f = FakeRepos::new();
        let c = Core::new(
            Repos::from_one(f.clone()),
            CoreConfig {
                server_id: engine_domain::Id::from_bytes([1; 16]),
                server_name: "t".into(),
                quick_connect_enabled: true,
            },
        );
        (f, c)
    }

    #[test]
    fn a_fresh_install_has_only_the_unfinished_features_off_and_records_an_empty_list() {
        let (f, c) = core();
        assert!(
            c.init_advanced(AdvancedProbe::default())
                .unwrap()
                .is_empty()
        );
        for feat in Feature::ALL {
            assert_eq!(c.feature_on(*feat), SHOWN.contains(feat), "{feat:?}");
        }
        assert_eq!(c.features_on(), SHOWN);
        for off in [Feature::Books, Feature::WishCleanup, Feature::DeleteFiles] {
            assert!(!c.feature_on(off), "{off:?}");
        }
        assert!(
            !c.settings().get_bool(Key::OptimizeEnabled).unwrap(),
            "shown, but nothing is prepared"
        );
        assert_eq!(
            SettingRepo::get(&f, "advanced.keep").unwrap(),
            Some(json!(""))
        );
    }

    #[test]
    fn the_music_pages_are_no_hidden_feature_and_an_old_list_that_names_them_still_reads() {
        let (f, c) = core();
        SettingRepo::set(&f, "advanced.keep", json!("music-pages,books"), 1).unwrap();
        assert!(Feature::from_name("music-pages").is_none());
        let with = |more: &[Feature]| {
            let all: BTreeSet<_> = SHOWN.iter().chain(more).copied().collect();
            all.into_iter().collect::<Vec<_>>()
        };
        assert_eq!(c.features_on(), with(&[Feature::Books]));
        c.keep_feature(Feature::WishCleanup).unwrap();
        assert_eq!(
            c.features_on(),
            with(&[Feature::Books, Feature::WishCleanup])
        );
        c.settings()
            .set_bool(Key::AdvancedFeatures, true, 1)
            .unwrap();
        assert!(c.features_on().iter().all(|f| f.name() != "music-pages"));
    }

    #[test]
    fn an_upgrade_keeps_exactly_the_features_the_install_already_used() {
        let (f, c) = core();
        SettingRepo::set(&f, "requests.cleanup", json!({"enabled": true}), 1).unwrap();
        SettingRepo::set(&f, "requests.overrides", json!([{"id": 1}]), 1).unwrap();
        SettingRepo::set(&f, "hooks.inbound", json!([]), 1).unwrap();
        LibraryRepo::create(
            &f,
            NewLibrary {
                name: "Books".into(),
                kind: LibraryKind::Books,
                roots: vec![std::path::PathBuf::from("/books")],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
        let kept = c
            .init_advanced(AdvancedProbe {
                optimized: true,
                ..AdvancedProbe::default()
            })
            .unwrap();
        let names: Vec<_> = kept.iter().map(|f| f.name()).collect();
        assert_eq!(
            names,
            [
                "optimized-versions",
                "books",
                "wish-cleanup",
                "wish-overrides"
            ]
        );
        assert!(c.feature_on(Feature::Books) && c.feature_on(Feature::WishCleanup));
        assert!(!kept.contains(&Feature::Hooks), "an empty list is not use");
        // Copies existed: optimized versions keep running although the default is now off.
        assert!(c.settings().get_bool(Key::OptimizeEnabled).unwrap());
        // Only once: a later start changes nothing, also when more data appeared.
        SettingRepo::set(&f, "hooks.inbound", json!([{"id": 1}]), 2).unwrap();
        assert!(
            c.init_advanced(AdvancedProbe::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn names_of_removed_features_in_an_old_list_are_ignored_and_the_packs_keep_their_old_name() {
        let (f, c) = core();
        SettingRepo::set(
            &f,
            "advanced.keep",
            json!("dlna,ldap,oidc,web-push,dvr,own-channels,books"),
            1,
        )
        .unwrap();
        // Nothing to record again: the list is already there.
        assert!(
            c.init_advanced(AdvancedProbe::default())
                .unwrap()
                .is_empty()
        );
        let on: Vec<_> = c.features_on().iter().map(|f| f.name()).collect();
        assert_eq!(on.len(), SHOWN.len() + 1, "{on:?}");
        assert!(on.contains(&"books") && on.contains(&"channel-packs"));
        assert!(c.feature_on(Feature::ChannelPacks));
    }

    #[test]
    fn the_advanced_switch_brings_everything_back_and_only_for_admins() {
        let (_f, c) = core();
        c.init_advanced(AdvancedProbe::default()).unwrap();
        assert!(!c.feature_on(Feature::Books));
        c.settings()
            .set_bool(Key::AdvancedFeatures, true, 1)
            .unwrap();
        assert!(c.advanced_on());
        let c = c.with_delete_files_released(true);
        for feat in Feature::ALL {
            assert!(c.feature_on(*feat), "{feat:?}");
        }
        assert_eq!(c.features_on().len(), Feature::ALL.len());
        assert!(c.require_feature(Feature::Books).is_ok());
        c.settings()
            .set_bool(Key::AdvancedFeatures, false, 2)
            .unwrap();
        assert!(c.require_feature(Feature::Books).is_err());
    }

    #[test]
    fn deleting_files_is_locked_whatever_is_switched_on_or_was_kept() {
        let (f, c) = core();
        SettingRepo::set(&f, "advanced.keep", json!("books,delete-files"), 1).unwrap();
        assert!(
            !c.feature_on(Feature::DeleteFiles),
            "kept by an older version"
        );
        assert!(c.feature_on(Feature::Books));
        assert!(!c.features_on().contains(&Feature::DeleteFiles));
        c.settings()
            .set_bool(Key::AdvancedFeatures, true, 1)
            .unwrap();
        assert!(!c.feature_on(Feature::DeleteFiles));
        assert!(!c.features_on().contains(&Feature::DeleteFiles));
        assert!(c.feature_on(Feature::Books));
    }

    #[test]
    fn optimized_versions_need_their_own_switch_and_video_conversion() {
        let (_f, c) = core();
        assert!(!c.optimize_on());
        c.settings()
            .set_bool(Key::OptimizeEnabled, true, 1)
            .unwrap();
        assert!(!c.optimize_on(), "convert video is off");
        c.settings()
            .set_bool(Key::TranscodingEnabled, true, 1)
            .unwrap();
        assert!(c.optimize_on());
    }
}
