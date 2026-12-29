//! The transcoding master switch: one place that says whether video may be
//! converted, the upgrade rule for installs that already existed, the limits as settings, the
//! "first non-Swiftly client" hint and the data of the admin page.
//!
//! Off means: no video re-encode, ever. Remux (direct stream) and every conversion of sound stay
//! allowed (the AAC track of a video, music, offline copies, cue sheet slices): the switch is about
//! the picture only, sound asks for the person's right and nothing else.

use engine_domain::{EngineError, Result};

use crate::advanced::Feature;
use crate::settings::{Key, Settings};
use crate::{Core, Session};

/// Machine-readable reason a client receives when the switch is off.
pub const OFF_REASON: &str = "transcoding_off";
/// What the client shows next to that reason.
pub const OFF_TEXT: &str = "Diese Datei muss umgewandelt werden. Die Umwandlung ist auf diesem Server ausgeschaltet. Ein Admin kann sie unter Einstellungen \u{203a} Umwandeln anschalten.";

/// The same for a DVD folder (its VOBs are always converted into one stream).
pub const DISC_OFF_TEXT: &str =
    "DVD-Ordner werden umgewandelt. Die Umwandlung ist auf diesem Server ausgeschaltet.";

/// A cue sheet track (its slice is cut out of the album file with ffmpeg) for a person who may not
/// convert.
pub const CUE_NO_RIGHT_TEXT: &str =
    "Cue-Alben brauchen die Umwandlung. Dein Konto darf auf diesem Server nicht umwandeln.";

/// What the client shows when a subtitle has to be burned into the picture and conversion is off.
pub const SUBTITLE_OFF_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Sie ist auf diesem Server ausgeschaltet, das Video läuft ohne Untertitel. Ein Admin kann sie unter Einstellungen \u{203a} Umwandeln anschalten.";
/// The same when this server has no transcoder (no ffmpeg).
pub const SUBTITLE_NO_FFMPEG_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Auf diesem Server fehlt ffmpeg, das Video läuft ohne Untertitel.";

/// The file needs the converter and the account may not use it.
pub const NO_RIGHT_TEXT: &str = "Diese Datei muss umgewandelt werden. Dein Konto darf auf diesem Server nicht umwandeln. Ein Admin kann das bei deiner Person erlauben.";
/// The same for a subtitle that has to be burned in.
pub const SUBTITLE_NO_RIGHT_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Dein Konto darf auf diesem Server nicht umwandeln, das Video läuft ohne Untertitel.";

/// Who is a Swiftly app: its client name says so (`Swiftly Player`, `Swiftly Engine Web`).
pub fn is_swiftly_client(name: &str) -> bool {
    name.to_ascii_lowercase().contains("swiftly")
}

/// One running conversion for the admin list.
#[derive(Debug, Clone)]
pub struct NowTranscoding {
    pub user: String,
    pub title: Option<String>,
    /// Always `video` or `remux`: what the job does.
    pub kind: &'static str,
    /// Why, when the server knows (the client's play request does not reach the manager).
    pub reason: Option<String>,
    /// Realtime factor, when known.
    pub speed: Option<f32>,
    pub running_secs: u64,
}

#[derive(Debug, Clone)]
pub struct TranscodingView {
    pub enabled: bool,
    /// ffmpeg is installed and works.
    pub available: bool,
    pub hwaccel: Option<String>,
    pub max_concurrent: u32,
    pub max_per_user: u32,
    pub min_free_gb: u32,
    pub hevc_output: bool,
    /// What the running manager uses (limits apply at the next start).
    pub effective_max_concurrent: Option<usize>,
    pub effective_max_per_user: Option<usize>,
    pub foreign_client_seen: bool,
    pub now_transcoding: Vec<NowTranscoding>,
}

/// The hardware page: what the GPU can do, from the newest probe.
#[derive(Debug, Clone)]
pub struct HardwareView {
    /// ffmpeg works (a probe is possible).
    pub available: bool,
    /// A test runs right now.
    pub testing: bool,
    pub report: Option<engine_ffmpeg::HwReport>,
    /// What the running transcoder uses: `none`, `qsv` or `vaapi`.
    pub active: Option<String>,
}

/// A partial change from `PATCH /admin/transcoding`.
#[derive(Debug, Clone, Default)]
pub struct TranscodingPatch {
    pub enabled: Option<bool>,
    pub max_concurrent: Option<u32>,
    pub max_per_user: Option<u32>,
    pub min_free_gb: Option<u32>,
    pub hevc_output: Option<bool>,
}

impl Core {
    /// One stored setting by its raw key (data the engine keeps for itself, like an artist's
    /// profile credit); `None` when absent or unreadable.
    pub fn setting_json(&self, key: &str) -> Option<serde_json::Value> {
        self.r().settings.get(key).ok().flatten()
    }

    pub fn settings(&self) -> Settings {
        Settings::new(std::sync::Arc::clone(&self.r().settings))
    }

    /// The streaming cap in bit/s for this request (Jellyfin `GetMaxBitrate`): the client's own
    /// ask, lowered to the person's remote limit (else the server default) when the client is not
    /// on the LAN. `None` = no cap. A failing settings read counts as no server default.
    pub fn capped_bitrate(&self, s: &Session, local: bool, client: Option<u64>) -> Option<u64> {
        let mut limit = u64::from(s.user.policy.remote_client_bitrate_limit);
        if limit == 0 {
            limit = u64::from(
                self.settings()
                    .get_u32(Key::RemoteBitrateLimit)
                    .unwrap_or(0),
            );
        }
        if limit == 0 || local {
            return client;
        }
        Some(client.map_or(limit, |c| c.min(limit)))
    }

    /// May video be converted right now? A failing read counts as off (the safe side).
    pub fn transcoding_enabled(&self) -> bool {
        self.settings()
            .get_bool(Key::TranscodingEnabled)
            .unwrap_or(false)
    }

    /// May this person have sound converted or cut (music, an offline copy, a cue sheet slice)?
    /// Only the person's right counts, the server switch is about video.
    pub fn audio_conversion_allowed(&self, s: &Session) -> bool {
        s.user.policy.enable_transcoding
    }

    /// Call once at start. The first start decides for good (the one-time step `transcoding-switch`
    /// is marked done): an install that already has libraries or people gets the explicit value
    /// `true`, so the switch appearing in an update never takes playback away; a fresh, empty
    /// install is only marked and stays off, so the libraries and admin made in the setup never
    /// look like an upgrade on the next start. Returns whether it wrote `true` (the caller logs it).
    pub fn init_transcoding_setting(&self) -> Result<bool> {
        const STEP: &str = "transcoding-switch";
        let settings = self.settings();
        if settings.done(STEP)? {
            return Ok(false);
        }
        let has_row = self
            .r()
            .settings
            .get(Key::TranscodingEnabled.name())?
            .is_some();
        let existing = !has_row
            && (!self.r().libraries.list()?.is_empty() || !self.r().users.list()?.is_empty());
        if existing {
            settings.set_bool(Key::TranscodingEnabled, true, self.now())?;
        }
        settings.mark_done(STEP, self.now())?;
        Ok(existing)
    }

    /// May the GPU's HEVC output be used? An explicit choice (advanced) wins; without one it is on
    /// and the hardware decides (`hevc_choice` still asks what the GPU can encode). A failing read
    /// counts as off.
    pub fn hevc_allowed(&self) -> bool {
        let st = self.settings();
        match st.is_set(Key::TranscodingHevcOutput) {
            Ok(true) => st.get_bool(Key::TranscodingHevcOutput).unwrap_or(false),
            Ok(false) => true,
            Err(_) => false,
        }
    }

    /// Call once at start, after `init_advanced`. The limits follow the hardware by themselves now;
    /// an install that had set one keeps seeing them (the "convert-limits" feature stays on), and
    /// an existing install keeps HEVC off as it was (a new one lets the hardware decide).
    /// Returns whether it ran.
    pub fn init_convert_limits(&self) -> Result<bool> {
        const STEP: &str = "convert-limits";
        let st = self.settings();
        if st.done(STEP)? {
            return Ok(false);
        }
        let set = |k: Key| st.is_set(k).unwrap_or(false);
        let own_limits = st.get_u32(Key::TranscodingMaxConcurrent)? > 0
            || (set(Key::TranscodingMaxPerUser) && st.get_u32(Key::TranscodingMaxPerUser)? != 1)
            || (set(Key::TranscodingMinFreeGb) && st.get_u32(Key::TranscodingMinFreeGb)? != 2)
            || st.get_bool(Key::TranscodingHevcOutput)?;
        if own_limits {
            self.keep_feature(Feature::ConvertLimits)?;
        }
        let existing = !self.r().libraries.list()?.is_empty() || !self.r().users.list()?.is_empty();
        if existing && !set(Key::TranscodingHevcOutput) {
            st.set_bool(Key::TranscodingHevcOutput, false, self.now())?;
        }
        st.mark_done(STEP, self.now())?;
        Ok(true)
    }

    /// A person signed in with `client`. The first non-Swiftly client while transcoding is off
    /// sets the hint flag once. Never changes the switch itself; never fails the login.
    pub fn note_client_login(&self, client: &str) {
        if is_swiftly_client(client) || client == crate::session::SEERR_APP {
            return;
        }
        let settings = self.settings();
        let off = !settings.get_bool(Key::TranscodingEnabled).unwrap_or(false);
        let seen = settings
            .get_bool(Key::TranscodingForeignClientSeen)
            .unwrap_or(true);
        if off && !seen {
            let _ = settings.set_bool(Key::TranscodingForeignClientSeen, true, self.now());
        }
    }

    /// Whether the admin page shows the hint: a foreign client came and transcoding is off.
    pub fn transcoding_hint(&self) -> bool {
        let s = self.settings();
        !s.get_bool(Key::TranscodingEnabled).unwrap_or(false)
            && s.get_bool(Key::TranscodingForeignClientSeen)
                .unwrap_or(false)
    }

    pub fn transcoding_view(&self, s: &Session) -> Result<TranscodingView> {
        self.require_admin(s)?;
        let st = self.settings();
        let t = self.inner.transcoder.as_ref();
        let users: std::collections::HashMap<String, String> = self
            .r()
            .users
            .list()?
            .into_iter()
            .map(|u| (u.id.to_string(), u.name))
            .collect();
        let titles: std::collections::HashMap<String, String> = self
            .sessions(s, None)?
            .into_iter()
            .filter_map(|v| {
                let (np, item) = v.now_playing?;
                Some((np.extra.play_session_id?, item.row.title))
            })
            .collect();
        let now_transcoding = t
            .map(|t| {
                t.active_jobs()
                    .into_iter()
                    .map(|j| NowTranscoding {
                        user: users.get(&j.user).cloned().unwrap_or_default(),
                        title: titles.get(&j.session_id).cloned(),
                        kind: if j.heavy { "video" } else { "remux" },
                        reason: None,
                        speed: j.speed,
                        running_secs: j.running_secs,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(TranscodingView {
            enabled: st.get_bool(Key::TranscodingEnabled)?,
            available: t.is_some(),
            hwaccel: t.map(|t| t.hw_info().kind.to_string()),
            max_concurrent: st.get_u32(Key::TranscodingMaxConcurrent)?,
            max_per_user: st.get_u32(Key::TranscodingMaxPerUser)?,
            min_free_gb: st.get_u32(Key::TranscodingMinFreeGb)?,
            hevc_output: self.hevc_allowed(),
            effective_max_concurrent: t.map(|t| t.limits().heavy_global),
            effective_max_per_user: t.map(|t| t.limits().heavy_per_user),
            foreign_client_seen: st.get_bool(Key::TranscodingForeignClientSeen)?,
            now_transcoding,
        })
    }

    /// Administrators only. The limits apply at the next start of the server.
    pub fn transcoding_patch(&self, s: &Session, p: TranscodingPatch) -> Result<TranscodingView> {
        self.require_admin(s)?;
        let st = self.settings();
        let now = self.now();
        // The explicit limits are an advanced setting; without it they follow the hardware.
        let limits = p.max_concurrent.is_some()
            || p.max_per_user.is_some()
            || p.min_free_gb.is_some()
            || p.hevc_output.is_some();
        if limits {
            self.require_feature(Feature::ConvertLimits)?;
        }
        if p.max_per_user == Some(0) {
            return Err(EngineError::invalid("maxPerUser", "must be at least 1"));
        }
        if p.max_concurrent.is_some_and(|n| n > 64) || p.max_per_user.is_some_and(|n| n > 64) {
            return Err(EngineError::invalid("limits", "at most 64"));
        }
        if p.min_free_gb.is_some_and(|n| n > 100_000) {
            return Err(EngineError::invalid("minFreeGb", "too large"));
        }
        if let Some(v) = p.max_concurrent {
            st.set_u32(Key::TranscodingMaxConcurrent, v, now)?;
        }
        if let Some(v) = p.max_per_user {
            st.set_u32(Key::TranscodingMaxPerUser, v, now)?;
        }
        if let Some(v) = p.min_free_gb {
            st.set_u32(Key::TranscodingMinFreeGb, v, now)?;
        }
        if let Some(v) = p.hevc_output {
            st.set_bool(Key::TranscodingHevcOutput, v, now)?;
        }
        if let Some(v) = p.enabled {
            st.set_bool(Key::TranscodingEnabled, v, now)?;
        }
        self.audit(s, "transcoding", &p);
        self.transcoding_view(s)
    }

    /// `GET /admin/transcoding/hardware`. Administrators only.
    pub fn transcoding_hardware(&self, s: &Session) -> Result<HardwareView> {
        self.require_admin(s)?;
        let t = self.inner.transcoder.as_ref();
        Ok(HardwareView {
            available: t.is_some(),
            testing: t.is_some_and(|t| t.hardware_testing()),
            report: t.and_then(|t| t.hardware_report()),
            active: t.map(|t| t.hw_info().kind.clone()),
        })
    }

    /// `POST /admin/transcoding/hardware/test`: starts the test in the background and returns at
    /// once. A test that already runs is not started twice.
    pub fn transcoding_hardware_test(&self, s: &Session) -> Result<HardwareView> {
        self.require_admin(s)?;
        let t = self.inner.transcoder.as_ref().ok_or_else(|| {
            EngineError::invalid("transcoding", "ffmpeg is not available on this server")
        })?;
        t.start_hardware_test();
        self.transcoding_hardware(s)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod limits_tests {
    use super::*;
    use crate::{CoreConfig, Repos};
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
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

    fn add_library(f: &FakeRepos) {
        LibraryRepo::create(
            f,
            NewLibrary {
                name: "Films".into(),
                kind: LibraryKind::Movies,
                roots: vec![std::path::PathBuf::from("/media")],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
    }

    /// A new install has no limit rows, lets the hardware decide HEVC and shows no limits.
    #[test]
    fn a_fresh_install_follows_the_hardware_and_hides_the_limits() {
        let (f, c) = core();
        c.init_advanced(Default::default()).unwrap();
        assert!(c.init_convert_limits().unwrap());
        assert!(c.hevc_allowed(), "no choice: the hardware decides");
        for k in [
            "transcoding.max_concurrent",
            "transcoding.max_per_user",
            "transcoding.min_free_gb",
            "transcoding.hevc_output",
        ] {
            assert_eq!(SettingRepo::get(&f, k).unwrap(), None, "{k}");
        }
        assert!(!c.feature_on(Feature::ConvertLimits));
        assert!(!c.init_convert_limits().unwrap(), "only once");
    }

    /// An install that already ran keeps HEVC off as it was, and one that had set a limit keeps
    /// seeing the limits.
    #[test]
    fn an_existing_install_keeps_what_it_had() {
        let (f, c) = core();
        add_library(&f);
        c.init_advanced(Default::default()).unwrap();
        SettingRepo::set(&f, "transcoding.max_concurrent", json!(3), 1).unwrap();
        c.init_convert_limits().unwrap();
        assert!(
            !c.hevc_allowed(),
            "HEVC stays off for an install that had it off"
        );
        assert!(
            c.feature_on(Feature::ConvertLimits),
            "own limit: still shown"
        );
        assert_eq!(
            c.settings().get_u32(Key::TranscodingMaxConcurrent).unwrap(),
            3
        );

        // An install that had HEVC switched on keeps it on.
        let (f, c) = core();
        add_library(&f);
        c.init_advanced(Default::default()).unwrap();
        SettingRepo::set(&f, "transcoding.hevc_output", json!(true), 1).unwrap();
        c.init_convert_limits().unwrap();
        assert!(c.hevc_allowed());
    }
}
