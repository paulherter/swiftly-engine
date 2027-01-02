//! Typed access to the runtime switches stored in the `setting` table.
//!
//! New switches live HERE (add a [`Key`] variant with its kind and default), not in `config.rs`:
//! `config.rs` is for what the process needs before the database is open. A key string that is not
//! a [`Key`] cannot be read or written, and a value of the wrong type is rejected on set.

use std::sync::Arc;

use engine_domain::{EngineError, Result, SettingRepo};
use serde_json::Value;

/// The value type of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    U32,
    Text,
}

/// A default value, typed like its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Default {
    Bool(bool),
    U32(u32),
    Text(&'static str),
}

/// Every known setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// Whether the server may convert video at all (default off; an install that already had
    /// data when this switch appeared keeps it on, see `Core::init_transcoding_setting`).
    TranscodingEnabled,
    /// Most video conversions at once; 0 = automatic (hardware 2, else cores / 4).
    TranscodingMaxConcurrent,
    /// Most video conversions one person may run at once.
    TranscodingMaxPerUser,
    /// Hardware HEVC output (10-bit when the source is) for clients that ask for it; off keeps
    /// every conversion H.264. Read at every start, so a change applies to the next stream.
    TranscodingHevcOutput,
    /// The details about the card ([`engine_ffmpeg::hw::Tuning`] as JSON); empty = all automatic.
    TranscodingTuning,
    /// Free space the cache must keep, in GiB.
    TranscodingMinFreeGb,
    /// A client that is not a Swiftly app signed in while transcoding was off (set once; the
    /// admin page shows a hint until transcoding is turned on). Never switches anything on.
    TranscodingForeignClientSeen,
    /// Whether item pictures load without a token (default on: Jellyfin apps that fetch posters
    /// without signing in keep working). Off: they need a token, header, cookie or `api_key`; the
    /// login screen's avatars stay open either way. Read at start (the old `SWIFTLY_ANONYMOUS_IMAGES`
    /// is copied here once). Internal: no settings page shows it.
    ImagesAnonymous,
    /// The first-run wizard is open: set when `POST /setup` makes the first admin, cleared by
    /// `POST /setup/complete`. A reload during steps 2-5 resumes instead of landing on sign-in.
    SetupPending,
    /// Metadata language chosen in the wizard (e.g. `de-DE`); empty = automatic.
    MetadataLanguage,
    /// Metadata country chosen in the wizard (e.g. `DE`); empty = automatic.
    MetadataCountry,
    /// Address of the Seerr the admin connected in the wizard; empty = none.
    SeerrUrl,
    /// Keep every playback per user for the yearly Replay (default on). Off: no new rows.
    PlayHistory,
    /// The loudness night job (default on): measures tracks whose tags carry no ReplayGain, one
    /// file at a time inside the night window, and stores a track gain for them.
    MusicLoudness,
    /// Songs that sound alike (default on): the background job listens to short pieces of every
    /// song, and the radio and "similar" go by it.
    MusicSound,
    /// The one requests choice: `seerr` (Seerr answers), `builtin` (Swiftly Wish answers) or `off`;
    /// empty = not chosen (a connected Seerr answers, else Swiftly Wish). It replaces the old
    /// separate on/off switch `requests.enabled`. NOT in [`Key::ALL`]: only the validating admin route.
    RequestsSource,
    /// The Seerr key and the TMDB key, sealed (hex of `Seal::seal`). NOT in [`Key::ALL`]: no admin
    /// settings route can read or write them by name.
    SeerrKeySealed,
    TmdbKeySealed,
    /// The admin's AcoustID client key, sealed like the TMDB key (never listed, never returned).
    AcoustidKeySealed,
    /// Optimized versions on or off (OPT-1, default on).
    OptimizeEnabled,
    /// Share of the free cache disk the optimized versions may use, in percent (default 10).
    OptimizeCapPercent,
    /// People on a slow line: user ids, comma separated. Their titles are made first.
    OptimizeSlowUsers,
    /// Streaming cap in bit/s for clients outside the LAN when the person has none of their own
    /// (`Policy::remote_client_bitrate_limit`); 0 = no cap (default).
    RemoteBitrateLimit,
    /// From where a film or an episode stands under "Continue watching": one of [`crate::ResumeFrom::NAMES`], default
    /// `5%` as in Jellyfin. Read at every report. NOT in [`Key::ALL`]: only its own admin route.
    ResumeFrom,
    /// Time zone for user schedules (`Policy::access_schedules`), read through
    /// `Core::schedule_zone`: without one the zone of the machine counts. UTC,
    /// `UTC+2` and the European zones are known, see `rights::zone_offset_secs`.
    ServerTimeZone,
    /// When the admin pressed "run now" (Unix ms as text). Internal: not in [`Key::ALL`].
    OptimizeRunNowAt,
    /// Last measured line speeds, `user:unixms:kbps` joined by commas. Internal: not in [`Key::ALL`].
    OptimizeBandwidth,
    /// The user whose password still comes from the environment (user id as text). Internal: not
    /// in [`Key::ALL`]. See `engine_domain::BOOTSTRAP_PASSWORD_USER`.
    BootstrapPasswordUser,
    /// The hidden "Advanced" switch (default off): brings back the admin pages and routes of the
    /// features the beta hides (see `advanced.rs`). NOT in [`Key::ALL`]: only its own admin route.
    AdvancedFeatures,
    /// Features an existing install already used when the switch appeared, comma separated names
    /// (written once by `Core::init_advanced`). Internal: not in [`Key::ALL`].
    AdvancedKeep,
    /// Wish notices reach phones whose app is closed through the relay (default on). Off: no
    /// outgoing call at all. Internal until the admin page has the switch: own admin route.
    NotifyRelayEnabled,
    /// Address of the relay; empty = Swiftly's own. Internal: same route, which checks the address.
    NotifyRelayUrl,
    /// The name of the server as an administrator typed it; empty = the one of the configuration.
    /// NOT in [`Key::ALL`]: only its own admin route, which checks it.
    ServerName,
    /// Names of one-time start-up steps that already ran (settings merged, values copied from the
    /// environment), comma separated. Internal: not in [`Key::ALL`]. See [`Settings::done`].
    Migrated,
}

impl Key {
    pub const ALL: &'static [Key] = &[
        Key::TranscodingEnabled,
        Key::TranscodingMaxConcurrent,
        Key::TranscodingMaxPerUser,
        Key::TranscodingMinFreeGb,
        Key::TranscodingHevcOutput,
        Key::TranscodingTuning,
        Key::TranscodingForeignClientSeen,
        Key::ImagesAnonymous,
        Key::SetupPending,
        Key::MetadataLanguage,
        Key::MetadataCountry,
        Key::SeerrUrl,
        Key::PlayHistory,
        Key::MusicLoudness,
        Key::MusicSound,
        Key::OptimizeEnabled,
        Key::OptimizeCapPercent,
        Key::OptimizeSlowUsers,
        Key::RemoteBitrateLimit,
        Key::ServerTimeZone,
    ];

    /// Every variant, for the list of what an admin can see (`every_key!` in the tests keeps it whole).
    pub const EVERY: &'static [Key] = &[
        Key::TranscodingEnabled,
        Key::TranscodingMaxConcurrent,
        Key::TranscodingMaxPerUser,
        Key::TranscodingHevcOutput,
        Key::TranscodingTuning,
        Key::TranscodingMinFreeGb,
        Key::TranscodingForeignClientSeen,
        Key::ImagesAnonymous,
        Key::SetupPending,
        Key::MetadataLanguage,
        Key::MetadataCountry,
        Key::SeerrUrl,
        Key::PlayHistory,
        Key::MusicLoudness,
        Key::MusicSound,
        Key::RequestsSource,
        Key::SeerrKeySealed,
        Key::TmdbKeySealed,
        Key::AcoustidKeySealed,
        Key::OptimizeEnabled,
        Key::OptimizeCapPercent,
        Key::OptimizeSlowUsers,
        Key::RemoteBitrateLimit,
        Key::ResumeFrom,
        Key::ServerTimeZone,
        Key::OptimizeRunNowAt,
        Key::OptimizeBandwidth,
        Key::BootstrapPasswordUser,
        Key::AdvancedFeatures,
        Key::AdvancedKeep,
        Key::NotifyRelayEnabled,
        Key::NotifyRelayUrl,
        Key::ServerName,
        Key::Migrated,
    ];

    /// The name in the table and in the admin API.
    pub const fn name(self) -> &'static str {
        match self {
            Key::TranscodingEnabled => "transcoding.enabled",
            Key::TranscodingMaxConcurrent => "transcoding.max_concurrent",
            Key::TranscodingMaxPerUser => "transcoding.max_per_user",
            Key::TranscodingMinFreeGb => "transcoding.min_free_gb",
            Key::TranscodingHevcOutput => "transcoding.hevc_output",
            Key::TranscodingTuning => "transcoding.tuning",
            Key::TranscodingForeignClientSeen => "transcoding.foreign_client_seen",
            Key::ImagesAnonymous => "images.anonymous",
            Key::SetupPending => "setup.pending",
            Key::MetadataLanguage => "metadata.language",
            Key::MetadataCountry => "metadata.country",
            Key::SeerrUrl => "seerr.url",
            Key::PlayHistory => "stats.play_history",
            Key::MusicLoudness => "music.loudness",
            Key::MusicSound => "music.sound",
            Key::RequestsSource => "requests.source",
            Key::SeerrKeySealed => "seerr.key_sealed",
            Key::TmdbKeySealed => "metadata.tmdb_key_sealed",
            Key::AcoustidKeySealed => "music.acoustid_key_sealed",
            Key::OptimizeEnabled => "optimize.enabled",
            Key::OptimizeCapPercent => "optimize.cap_percent",
            Key::OptimizeSlowUsers => "optimize.slow_users",
            Key::RemoteBitrateLimit => "playback.remote_bitrate_limit",
            Key::ResumeFrom => "playback.resume_from",
            Key::ServerTimeZone => "server.time_zone",
            Key::OptimizeRunNowAt => "optimize.run_now_at",
            Key::OptimizeBandwidth => "optimize.bandwidth",
            Key::BootstrapPasswordUser => engine_domain::BOOTSTRAP_PASSWORD_USER,
            Key::AdvancedFeatures => "advanced.features",
            Key::AdvancedKeep => "advanced.keep",
            Key::NotifyRelayEnabled => "notify.relay_enabled",
            Key::NotifyRelayUrl => "notify.relay_url",
            Key::ServerName => "server.name",
            Key::Migrated => "settings.migrated",
        }
    }

    pub const fn kind(self) -> Kind {
        match self.default() {
            Default::Bool(_) => Kind::Bool,
            Default::U32(_) => Kind::U32,
            Default::Text(_) => Kind::Text,
        }
    }

    pub const fn default(self) -> Default {
        match self {
            Key::ImagesAnonymous
            | Key::PlayHistory
            | Key::MusicLoudness
            | Key::MusicSound
            | Key::NotifyRelayEnabled => Default::Bool(true),
            Key::OptimizeCapPercent => Default::U32(10),
            Key::RemoteBitrateLimit => Default::U32(0),
            Key::TranscodingEnabled
            | Key::TranscodingHevcOutput
            | Key::TranscodingForeignClientSeen
            | Key::SetupPending
            | Key::OptimizeEnabled
            | Key::AdvancedFeatures => Default::Bool(false),
            Key::ResumeFrom => Default::Text("5%"),
            Key::ServerTimeZone => Default::Text("Europe/Berlin"),
            Key::MetadataLanguage
            | Key::MetadataCountry
            | Key::SeerrUrl
            | Key::TranscodingTuning
            | Key::RequestsSource
            | Key::SeerrKeySealed
            | Key::TmdbKeySealed
            | Key::AcoustidKeySealed
            | Key::OptimizeSlowUsers
            | Key::OptimizeRunNowAt
            | Key::OptimizeBandwidth
            | Key::AdvancedKeep
            | Key::NotifyRelayUrl
            | Key::ServerName
            | Key::Migrated
            | Key::BootstrapPasswordUser => Default::Text(""),
            Key::TranscodingMaxConcurrent => Default::U32(0),
            Key::TranscodingMaxPerUser => Default::U32(1),
            Key::TranscodingMinFreeGb => Default::U32(2),
        }
    }

    /// The feature group this key belongs to; its admin page and routes are hidden unless that
    /// feature is on (see `Feature`).
    pub const fn feature(self) -> Option<crate::advanced::Feature> {
        use crate::advanced::Feature as F;
        match self {
            Key::OptimizeEnabled
            | Key::OptimizeCapPercent
            | Key::OptimizeSlowUsers
            | Key::OptimizeRunNowAt
            | Key::OptimizeBandwidth => Some(F::Optimized),
            Key::TranscodingMaxConcurrent
            | Key::TranscodingMaxPerUser
            | Key::TranscodingMinFreeGb
            | Key::TranscodingHevcOutput
            | Key::TranscodingTuning => Some(F::ConvertLimits),
            Key::MetadataLanguage | Key::MetadataCountry => Some(F::MetadataLocale),
            _ => None,
        }
    }

    /// Never shown to an admin as a setting: wizard state, sealed secrets, bookkeeping, and the loudness of music, which
    /// has a route of its own.
    pub const fn internal(self) -> bool {
        matches!(
            self,
            Key::TranscodingForeignClientSeen
                | Key::SetupPending
                | Key::RequestsSource
                | Key::SeerrKeySealed
                | Key::TmdbKeySealed
                | Key::AcoustidKeySealed
                | Key::MusicLoudness
                | Key::MusicSound
                | Key::OptimizeRunNowAt
                | Key::OptimizeBandwidth
                | Key::BootstrapPasswordUser
                | Key::AdvancedFeatures
                | Key::AdvancedKeep
                | Key::NotifyRelayEnabled
                | Key::NotifyRelayUrl
                | Key::ServerName
                | Key::Migrated
                | Key::ImagesAnonymous
        )
    }

    /// Maps a name from the outside (admin API) to a key; unknown names are `None`.
    pub fn from_name(name: &str) -> Option<Key> {
        Key::ALL.iter().copied().find(|k| k.name() == name)
    }
}

#[derive(Clone)]
pub struct Settings {
    repo: Arc<dyn SettingRepo>,
}

fn wrong(key: Key, want: Kind) -> EngineError {
    EngineError::invalid(key.name(), format!("setting is not of type {want:?}"))
}

impl Settings {
    pub fn new(repo: Arc<dyn SettingRepo>) -> Self {
        Settings { repo }
    }

    /// The stored value, or `None` when unset or stored with a type that no longer fits the key
    /// (then the default applies; a bad row must never break a request).
    fn stored(&self, key: Key) -> Result<Option<Value>> {
        self.repo.get(key.name())
    }

    /// Whether the key has a stored value (so "automatic" can be told from an explicit choice).
    pub fn is_set(&self, key: Key) -> Result<bool> {
        Ok(self.stored(key)?.is_some())
    }

    /// Whether the one-time step `name` already ran (see [`Key::Migrated`]).
    pub fn done(&self, name: &str) -> Result<bool> {
        Ok(self
            .get_string(Key::Migrated)?
            .split(',')
            .any(|n| n.trim() == name))
    }

    /// Records that the one-time step `name` ran.
    pub fn mark_done(&self, name: &str, now: i64) -> Result<()> {
        let mut names = self.get_string(Key::Migrated)?;
        if !names.split(',').any(|n| n.trim() == name) {
            if !names.is_empty() {
                names.push(',');
            }
            names.push_str(name);
        }
        self.put(Key::Migrated, Kind::Text, Value::String(names), now)
    }

    pub fn get_bool(&self, key: Key) -> Result<bool> {
        let Default::Bool(d) = key.default() else {
            return Err(wrong(key, Kind::Bool));
        };
        Ok(self.stored(key)?.and_then(|v| v.as_bool()).unwrap_or(d))
    }

    pub fn get_u32(&self, key: Key) -> Result<u32> {
        let Default::U32(d) = key.default() else {
            return Err(wrong(key, Kind::U32));
        };
        Ok(self
            .stored(key)?
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(d))
    }

    pub fn get_string(&self, key: Key) -> Result<String> {
        let Default::Text(d) = key.default() else {
            return Err(wrong(key, Kind::Text));
        };
        Ok(self
            .stored(key)?
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| d.to_owned()))
    }

    /// The zone for the hours of people, when one was chosen.
    pub fn time_zone(&self) -> Option<String> {
        let v = self.stored(Key::ServerTimeZone).ok().flatten()?;
        v.as_str().map(str::to_owned)
    }

    pub fn set_bool(&self, key: Key, value: bool, now: i64) -> Result<()> {
        self.put(key, Kind::Bool, Value::Bool(value), now)
    }

    pub fn set_u32(&self, key: Key, value: u32, now: i64) -> Result<()> {
        self.put(key, Kind::U32, Value::from(value), now)
    }

    /// Text is limited to 1024 bytes without control characters.
    pub fn set_string(&self, key: Key, value: &str, now: i64) -> Result<()> {
        if value.len() > 1024 || value.chars().any(char::is_control) {
            return Err(EngineError::invalid(
                key.name(),
                "text too long or not plain",
            ));
        }
        if key == Key::ServerTimeZone && !crate::rights::zone_known(value) {
            return Err(EngineError::invalid(key.name(), "unknown time zone"));
        }
        if key == Key::ResumeFrom && crate::ResumeFrom::named(value).is_none() {
            return Err(EngineError::invalid(key.name(), "unknown value"));
        }
        self.put(key, Kind::Text, Value::String(value.to_owned()), now)
    }

    /// Back to the default.
    pub fn reset(&self, key: Key) -> Result<()> {
        self.repo.remove(key.name())
    }

    fn put(&self, key: Key, kind: Kind, value: Value, now: i64) -> Result<()> {
        if key.kind() != kind {
            return Err(wrong(key, key.kind()));
        }
        self.repo.set(key.name(), value, now)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use engine_testkit::FakeRepos;

    fn s() -> (Arc<FakeRepos>, Settings) {
        let f = Arc::new(FakeRepos::new());
        (Arc::clone(&f), Settings::new(f))
    }

    #[test]
    fn defaults_apply_until_set() {
        let (_, s) = s();
        assert!(!s.get_bool(Key::TranscodingEnabled).unwrap());
        assert!(s.get_bool(Key::ImagesAnonymous).unwrap());
    }

    #[test]
    fn an_unknown_time_zone_is_refused() {
        let (_f, st) = s();
        assert!(
            st.set_string(Key::ServerTimeZone, "Mars/Olympus", 1)
                .is_err()
        );
        st.set_string(Key::ServerTimeZone, "Asia/Tokyo", 1).unwrap();
        assert_eq!(st.get_string(Key::ServerTimeZone).unwrap(), "Asia/Tokyo");
    }

    #[test]
    fn set_get_reset_round_trip() {
        let (f, s) = s();
        s.set_bool(Key::TranscodingEnabled, true, 5).unwrap();
        assert!(s.get_bool(Key::TranscodingEnabled).unwrap());
        assert_eq!(
            SettingRepo::get(&*f, "transcoding.enabled").unwrap(),
            Some(Value::Bool(true))
        );
        s.reset(Key::TranscodingEnabled).unwrap();
        assert!(!s.get_bool(Key::TranscodingEnabled).unwrap());
    }

    #[test]
    fn wrong_type_is_rejected() {
        let (_, s) = s();
        assert!(s.set_u32(Key::TranscodingEnabled, 3, 1).is_err());
        assert!(s.set_string(Key::ImagesAnonymous, "x", 1).is_err());
        assert!(s.get_u32(Key::TranscodingEnabled).is_err());
        assert!(s.get_string(Key::TranscodingEnabled).is_err());
    }

    #[test]
    fn a_bad_stored_row_falls_back_to_the_default() {
        let (f, s) = s();
        SettingRepo::set(&*f, "images.anonymous", Value::from("nope"), 1).unwrap();
        assert!(s.get_bool(Key::ImagesAnonymous).unwrap());
    }

    #[test]
    fn every_key_is_listed_once_with_its_own_name() {
        let mut names: Vec<_> = Key::EVERY.iter().map(|k| k.name()).collect();
        names.sort_unstable();
        let n = names.len();
        names.dedup();
        assert_eq!(names.len(), n, "a name is used twice");
        for k in Key::ALL {
            assert!(Key::EVERY.contains(k));
        }
    }

    /// The settings an admin sees, before and after hiding.
    #[test]
    fn the_beta_hides_most_settings_keys() {
        let before = Key::EVERY.iter().filter(|k| !k.internal()).count();
        let after = Key::EVERY
            .iter()
            .filter(|k| !k.internal() && k.feature().is_none())
            .count();
        eprintln!("settings keys an admin can see: before {before}, after {after}");
        assert!(after * 2 < before, "{after} of {before}");
    }

    #[test]
    fn names_round_trip_and_unknown_names_are_none() {
        for k in Key::ALL {
            assert_eq!(Key::from_name(k.name()), Some(*k));
        }
        assert_eq!(Key::from_name("nope"), None);
    }

    #[test]
    fn one_time_steps_are_remembered_by_name() {
        let (_, s) = s();
        assert!(!s.done("a").unwrap());
        s.mark_done("a", 1).unwrap();
        s.mark_done("b", 1).unwrap();
        s.mark_done("a", 1).unwrap();
        assert!(s.done("a").unwrap() && s.done("b").unwrap() && !s.done("ab").unwrap());
        assert_eq!(s.get_string(Key::Migrated).unwrap(), "a,b");
        assert!(!s.is_set(Key::TranscodingMaxConcurrent).unwrap());
        s.set_u32(Key::TranscodingMaxConcurrent, 0, 1).unwrap();
        assert!(s.is_set(Key::TranscodingMaxConcurrent).unwrap());
    }

    /// The metadata language and country follow the time zone; their fields are advanced only.
    #[test]
    fn the_metadata_language_and_country_are_advanced_settings() {
        use crate::advanced::Feature;
        for k in [Key::MetadataLanguage, Key::MetadataCountry] {
            assert_eq!(k.feature(), Some(Feature::MetadataLocale), "{k:?}");
            assert_eq!(k.default(), Default::Text(""), "empty = automatic");
        }
        assert!(Feature::from_name("metadata-locale").is_some());
    }

    /// The variants by name. The `match` has no other arm: a new key does not build until it stands
    /// here, and then it must be in [`Key::EVERY`], so no setting slips past the five below.
    macro_rules! every_key {
        ($($k:ident)*) => {{
            fn known(k: Key) -> Key {
                match k {
                    $(Key::$k => k,)*
                }
            }
            [$(known(Key::$k)),*]
        }};
    }

    #[test]
    fn no_key_is_missing_from_every() {
        let all = every_key!(
            TranscodingEnabled TranscodingMaxConcurrent TranscodingMaxPerUser
            TranscodingHevcOutput TranscodingMinFreeGb TranscodingForeignClientSeen
            TranscodingTuning ImagesAnonymous SetupPending MetadataLanguage MetadataCountry SeerrUrl PlayHistory
            MusicLoudness MusicSound RequestsSource SeerrKeySealed TmdbKeySealed AcoustidKeySealed
            OptimizeEnabled OptimizeCapPercent OptimizeSlowUsers RemoteBitrateLimit
            ResumeFrom ServerTimeZone OptimizeRunNowAt OptimizeBandwidth BootstrapPasswordUser
            AdvancedFeatures AdvancedKeep NotifyRelayEnabled NotifyRelayUrl ServerName
            Migrated
        );
        for k in all {
            assert!(Key::EVERY.contains(&k), "{k:?} is not in Key::EVERY");
        }
        assert_eq!(all.len(), Key::EVERY.len());
    }

    /// What an admin still sees as a setting once the duplicates are merged, one source per value:
    /// exactly these six.
    #[test]
    fn the_settings_an_admin_sees_are_these_few() {
        let mut names: Vec<_> = Key::EVERY
            .iter()
            .filter(|k| !k.internal() && k.feature().is_none())
            .map(|k| k.name())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "playback.remote_bitrate_limit",
                "playback.resume_from",
                "seerr.url",
                "server.time_zone",
                "stats.play_history",
                "transcoding.enabled"
            ]
        );
    }
}
