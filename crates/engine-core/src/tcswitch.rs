//! The transcoding master switch: one place that says whether video may be
//! converted, the upgrade rule for installs that already existed, the limits as settings, the
//! "first non-Swiftly client" hint and the data of the admin page.
//!
//! Off means: no video re-encode, ever. Remux (direct stream) and every conversion of sound stay
//! allowed (the AAC track of a video, music, offline copies, cue sheet slices): the switch is about
//! the picture only, sound asks for the person's right and nothing else.

use engine_domain::{EngineError, FileKind, Id, Result};

use crate::advanced::Feature;
use crate::conditions::{Rate, rate_of};
use crate::library::SourceView;
use crate::settings::{Key, Settings};
use crate::{Core, Session};

/// The mark of an install that was new when the switch learned to follow the graphics card.
const BY_CARD: &str = "transcoding-by-card";

/// Machine-readable reason a client receives when the switch is off.
pub const OFF_REASON: &str = "transcoding_off";
/// What the client shows next to that reason.
pub const OFF_TEXT: &str = "Diese Datei muss umgewandelt werden. Die Umwandlung ist auf diesem Server ausgeschaltet. Ein Admin kann sie unter Einstellungen \u{203a} Transcoding anschalten.";

/// The same for a DVD folder (its VOBs are always converted into one stream).
pub const DISC_OFF_TEXT: &str =
    "DVD-Ordner werden umgewandelt. Die Umwandlung ist auf diesem Server ausgeschaltet.";

/// A cue sheet track (its slice is cut out of the album file with ffmpeg) for a person who may not
/// convert.
pub const CUE_NO_RIGHT_TEXT: &str =
    "Cue-Alben brauchen die Umwandlung. Dein Konto darf auf diesem Server kein Transcoding nutzen.";

/// What the client shows when a subtitle has to be burned into the picture and conversion is off.
pub const SUBTITLE_OFF_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Sie ist auf diesem Server ausgeschaltet, das Video läuft ohne Untertitel. Ein Admin kann sie unter Einstellungen \u{203a} Transcoding anschalten.";
/// The same when this server has no transcoder (no ffmpeg).
pub const SUBTITLE_NO_FFMPEG_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Auf diesem Server fehlt ffmpeg, das Video läuft ohne Untertitel.";

/// The file needs the converter and the account may not use it.
pub const NO_RIGHT_TEXT: &str = "Diese Datei muss umgewandelt werden. Dein Konto darf auf diesem Server kein Transcoding nutzen. Ein Admin kann das bei deiner Person erlauben.";
/// The same for a subtitle that has to be burned in.
pub const SUBTITLE_NO_RIGHT_TEXT: &str = "Dieser Untertitel müsste ins Bild eingebrannt werden, dafür ist eine Umwandlung nötig. Dein Konto darf auf diesem Server kein Transcoding nutzen, das Video läuft ohne Untertitel.";

/// Who is a Swiftly app: its client name says so (`Swiftly Player`, `Swiftly Engine Web`).
pub fn is_swiftly_client(name: &str) -> bool {
    name.to_ascii_lowercase().contains("swiftly")
}

/// How many play decisions are remembered (in memory, a restart forgets them).
const MAX_DECISIONS: usize = 50;
/// The same question again within this time (an app that asks on every page) is the same line.
const SAME_DECISION_MS: i64 = 10 * 60 * 1000;

/// The words of [`PlayDecided::method`].
pub mod method {
    /// The file as it is.
    pub const ORIGINAL: &str = "original";
    /// Picture and sound as they are, in another container.
    pub const REPACKED: &str = "repacked";
    pub const SOUND_CONVERTED: &str = "sound_converted";
    pub const PICTURE_CONVERTED: &str = "picture_converted";
    /// A copy that was made before.
    pub const PREMADE: &str = "premade";
    /// Nothing the client could play.
    pub const REFUSED: &str = "refused";
}

/// What an API decided for one film: the input of [`Core::note_decision`].
pub struct Decided<'a> {
    /// `swiftly` or `jellyfin`.
    pub api: &'static str,
    pub play_session: &'a str,
    pub item: Id,
    pub source: &'a SourceView,
    pub method: &'static str,
    /// Limits in bit/s: what the client asked for, and what is left after the person's and the
    /// server's cap.
    pub limit_asked: Option<u64>,
    pub limit: Option<u64>,
    /// Stable words, never empty ([`crate::transcode::Verdict::why`]).
    pub reasons: Vec<&'static str>,
    /// The master switch at that moment.
    pub conversion_on: bool,
}

/// One remembered decision.
#[derive(Debug, Clone)]
pub struct PlayDecided {
    pub at: i64,
    play_session: String,
    user_id: Id,
    device: Id,
    item: Id,
    pub user: String,
    /// The app as it signed in.
    pub app: String,
    /// Only for an administrator who may see the item.
    pub title: Option<String>,
    pub api: &'static str,
    pub method: &'static str,
    pub limit_asked: Option<u64>,
    pub limit: Option<u64>,
    /// bit/s; `None` when nobody knows.
    pub bitrate: Option<u64>,
    /// `known` (the file says it), `estimated` (size over duration) or `unknown`.
    pub bitrate_source: &'static str,
    pub reasons: Vec<&'static str>,
    /// The master switch and the person's right at that moment.
    pub conversion_on: bool,
    pub may_convert: bool,
    /// The client was told to take a stream and fetched the file all the same.
    pub original_taken: bool,
    /// The conversion could not start: every place was taken.
    no_free_slot: bool,
}

impl PlayDecided {
    fn same_as(&self, o: &PlayDecided) -> bool {
        (self.user_id, self.device, self.item) == (o.user_id, o.device, o.item)
            && (self.method, self.limit_asked, self.limit) == (o.method, o.limit_asked, o.limit)
            && self.reasons == o.reasons
            && o.at - self.at < SAME_DECISION_MS
    }
}

pub(crate) type Decisions = std::sync::Mutex<std::collections::VecDeque<PlayDecided>>;

/// One running conversion for the admin list.
#[derive(Debug, Clone)]
pub struct NowTranscoding {
    pub user: String,
    pub title: Option<String>,
    /// Always `video` or `remux`: what the job does.
    pub kind: &'static str,
    /// Why: the first of `reasons`. `None` when the client never asked how to play the file.
    pub reason: Option<String>,
    pub reasons: Vec<&'static str>,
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
    pub details: TranscodingDetails,
    pub tuning: engine_ffmpeg::hw::Tuning,
    /// What the running manager uses (limits apply at the next start).
    pub effective_max_concurrent: Option<usize>,
    pub effective_max_per_user: Option<usize>,
    pub foreign_client_seen: bool,
    pub now_transcoding: Vec<NowTranscoding>,
    /// The newest play decisions first, also the films that stay original.
    pub decisions: Vec<PlayDecided>,
}

/// One value somebody may set: their own, else what the server takes by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail<T> {
    pub own: Option<T>,
    pub automatic: T,
}

/// A graphics card that can convert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Its node, or `nvenc`.
    pub id: String,
    pub name: String,
    pub vendor: String,
}

/// The values for an unusual setup.
#[derive(Debug, Clone)]
pub struct TranscodingDetails {
    pub max_concurrent: Detail<u32>,
    pub max_per_user: Detail<u32>,
    pub min_free_gb: Detail<u32>,
    pub hevc_output: Detail<bool>,
    /// The cards that work; the server takes the first by itself.
    pub cards: Vec<Card>,
}

/// What `automatic` of the patch can name.
pub const DETAILS: &[&str] = &["maxConcurrent", "maxPerUser", "minFreeGb", "hevcOutput"];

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
    /// Names of [`DETAILS`] that go back to what the server takes by itself.
    pub automatic: Vec<String>,
    pub tuning: Option<engine_ffmpeg::hw::Tuning>,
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

    /// May video be converted right now? A failing read counts as off (the safe side). On a new install nobody has
    /// touched the switch of, it goes on by itself once a graphics card passed the test, and stays what it then is.
    pub fn transcoding_enabled(&self) -> bool {
        let st = self.settings();
        match st.is_set(Key::TranscodingEnabled) {
            Ok(true) => st.get_bool(Key::TranscodingEnabled).unwrap_or(false),
            Ok(false) => {
                let card = self
                    .inner
                    .transcoder
                    .as_ref()
                    .and_then(engine_ffmpeg::TranscodeManager::hardware_report)
                    .is_some_and(|r| !engine_ffmpeg::HwInfo::cards(&r).is_empty())
                    && st.done(BY_CARD).unwrap_or(false);
                card && st
                    .set_bool(Key::TranscodingEnabled, true, self.now())
                    .is_ok()
            }
            Err(_) => false,
        }
    }

    /// May this person have sound converted or cut (music, an offline copy, a cue sheet slice)?
    /// Only the person's right counts, the server switch is about video.
    pub fn audio_conversion_allowed(&self, s: &Session) -> bool {
        s.user.policy.enable_transcoding
    }

    /// Call once at start, before anything is set up. Only a new server (nothing in it, the switch never touched) is
    /// marked to follow its graphics card, see `transcoding_enabled`. One that has libraries or people stays off until
    /// somebody switches it on, and a choice somebody made stays as it is. The first start decides for good (the step
    /// `transcoding-switch`), so the libraries and the administrator made in the setup change nothing.
    pub fn init_transcoding_setting(&self) -> Result<()> {
        const STEP: &str = "transcoding-switch";
        let settings = self.settings();
        if settings.done(STEP)? {
            return Ok(());
        }
        let new = !settings.is_set(Key::TranscodingEnabled)?
            && self.r().libraries.list()?.is_empty()
            && self.r().users.list()?.is_empty();
        if new {
            settings.mark_done(BY_CARD, self.now())?;
        }
        settings.mark_done(STEP, self.now())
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
        let off = !self.transcoding_enabled();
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
        !self.transcoding_enabled()
            && s.get_bool(Key::TranscodingForeignClientSeen)
                .unwrap_or(false)
    }

    fn decisions(&self) -> std::sync::MutexGuard<'_, std::collections::VecDeque<PlayDecided>> {
        self.inner
            .plans
            .decisions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Remembers how a film was decided and says it in the log. Songs are left out: a playlist
    /// would push every film off the list.
    pub fn note_decision(&self, s: &Session, d: Decided<'_>) {
        if d.source.file.kind != FileKind::Video {
            return;
        }
        let rate = rate_of(d.source);
        let new = PlayDecided {
            at: self.now(),
            play_session: d.play_session.to_owned(),
            user_id: s.user.id,
            device: s.device.id,
            item: d.item,
            user: s.user.name.clone(),
            app: s.device.app.clone(),
            title: None,
            api: d.api,
            method: d.method,
            limit_asked: d.limit_asked,
            limit: d.limit,
            bitrate: rate.and_then(Rate::bps),
            bitrate_source: rate.map_or("unknown", Rate::word),
            reasons: d.reasons,
            conversion_on: d.conversion_on,
            may_convert: s.user.policy.enable_transcoding,
            original_taken: false,
            no_free_slot: false,
        };
        let mut all = self.decisions();
        if let Some(i) = all.iter().position(|o| o.same_as(&new)) {
            all.remove(i);
        } else {
            tracing::info!(
                user = %new.user,
                app = %new.app,
                item = %new.item,
                api = new.api,
                method = new.method,
                reasons = %new.reasons.join(","),
                limit_asked = new.limit_asked,
                limit = new.limit,
                bitrate = new.bitrate,
                bitrate_source = new.bitrate_source,
                conversion_on = new.conversion_on,
                may_convert = new.may_convert,
                "play decision"
            );
        }
        all.push_front(new);
        all.truncate(MAX_DECISIONS);
    }

    /// The client fetches the file itself. When it was told to take a stream (or that nothing
    /// works), the record says so; nothing is blocked.
    pub fn note_original_taken(&self, s: &Session, item: Id) {
        let mut all = self.decisions();
        let newest = all
            .iter_mut()
            .find(|d| (d.user_id, d.device, d.item) == (s.user.id, s.device.id, item));
        if let Some(d) = newest
            && d.method != method::ORIGINAL
            && !d.original_taken
        {
            d.original_taken = true;
            tracing::info!(
                user = %d.user,
                app = %d.app,
                item = %item,
                decided = d.method,
                "the app plays the original instead of what was decided"
            );
        }
    }

    /// Whether the conversion of `play_session` found a free place.
    pub(crate) fn note_slot(&self, s: &Session, play_session: &str, free: bool) {
        let mut all = self.decisions();
        if let Some(d) = all
            .iter_mut()
            .find(|d| d.user_id == s.user.id && d.play_session == play_session)
            && d.no_free_slot == free
        {
            d.no_free_slot = !free;
            if !free {
                tracing::info!(
                    user = %d.user,
                    app = %d.app,
                    item = %d.item,
                    "a conversion has to wait: every place is taken"
                );
            }
        }
    }

    /// The list for an administrator, newest first.
    fn decided(&self, s: &Session) -> Vec<PlayDecided> {
        let mut all: Vec<PlayDecided> = self.decisions().iter().cloned().collect();
        for d in &mut all {
            d.title = self.visible_row(s, d.item).ok().map(|r| r.title);
            if d.no_free_slot {
                d.reasons.push("no_free_slot");
            }
        }
        all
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
        let decisions = self.decided(s);
        let now_transcoding = t
            .map(|t| {
                t.active_jobs()
                    .into_iter()
                    .map(|j| {
                        let known = decisions.iter().find(|d| {
                            d.play_session == j.session_id && d.user_id.to_string() == j.user
                        });
                        let reasons = known.map(|d| d.reasons.clone()).unwrap_or_default();
                        NowTranscoding {
                            user: users.get(&j.user).cloned().unwrap_or_default(),
                            title: titles
                                .get(&j.session_id)
                                .cloned()
                                .or_else(|| known.and_then(|d| d.title.clone())),
                            kind: if j.heavy { "video" } else { "remux" },
                            reason: reasons.first().map(|r| (*r).to_owned()),
                            reasons,
                            speed: j.speed,
                            running_secs: j.running_secs,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(TranscodingView {
            enabled: self.transcoding_enabled(),
            details: self.transcoding_details()?,
            available: t.is_some(),
            hwaccel: t.map(|t| t.hw_info().kind.to_string()),
            max_concurrent: st.get_u32(Key::TranscodingMaxConcurrent)?,
            max_per_user: st.get_u32(Key::TranscodingMaxPerUser)?,
            min_free_gb: st.get_u32(Key::TranscodingMinFreeGb)?,
            hevc_output: self.hevc_allowed(),
            tuning: self.transcoding_tuning(),
            effective_max_concurrent: t.map(|t| t.limits().heavy_global),
            effective_max_per_user: t.map(|t| t.limits().heavy_per_user),
            foreign_client_seen: st.get_bool(Key::TranscodingForeignClientSeen)?,
            now_transcoding,
            decisions,
        })
    }

    fn transcoding_details(&self) -> Result<TranscodingDetails> {
        let st = self.settings();
        let hw = self.inner.transcoder.as_ref().map(|t| t.hw_info());
        // Out of the whole report: the choice of one card must not hide the others.
        let report = self
            .inner
            .transcoder
            .as_ref()
            .and_then(engine_ffmpeg::TranscodeManager::hardware_report);
        let cards: Vec<Card> = report
            .iter()
            .flat_map(engine_ffmpeg::HwInfo::cards)
            .map(|d| Card {
                id: engine_ffmpeg::HwInfo::card_id(d).to_owned(),
                name: d.name.clone().unwrap_or_else(|| d.vendor.clone()),
                vendor: d.vendor.clone(),
            })
            .collect();
        let auto = engine_ffmpeg::Limits::auto(!cards.is_empty());
        let own = |k: Key| -> Result<Option<u32>> {
            Ok(if st.is_set(k)? {
                Some(st.get_u32(k)?)
            } else {
                None
            })
        };
        Ok(TranscodingDetails {
            max_concurrent: Detail {
                own: own(Key::TranscodingMaxConcurrent)?.filter(|n| *n > 0),
                automatic: u32::try_from(auto.heavy_global).unwrap_or(u32::MAX),
            },
            max_per_user: Detail {
                own: own(Key::TranscodingMaxPerUser)?,
                automatic: u32::try_from(auto.heavy_per_user).unwrap_or(u32::MAX),
            },
            min_free_gb: Detail {
                own: own(Key::TranscodingMinFreeGb)?,
                automatic: u32::try_from(auto.min_free_bytes >> 30).unwrap_or(u32::MAX),
            },
            hevc_output: Detail {
                own: if st.is_set(Key::TranscodingHevcOutput)? {
                    Some(st.get_bool(Key::TranscodingHevcOutput)?)
                } else {
                    None
                },
                automatic: hw.as_ref().is_some_and(|h| h.can_hevc_encode(false)),
            },
            cards,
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
            || p.hevc_output.is_some()
            || p.tuning.is_some()
            || !p.automatic.is_empty();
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
        if let Some(t) = &p.tuning {
            self.check_tuning(t)?;
        }
        if let Some(n) = p.automatic.iter().find(|n| !DETAILS.contains(&n.as_str())) {
            return Err(EngineError::invalid("automatic", format!("unknown: {n}")));
        }
        for n in &p.automatic {
            st.reset(match n.as_str() {
                "maxConcurrent" => Key::TranscodingMaxConcurrent,
                "maxPerUser" => Key::TranscodingMaxPerUser,
                "minFreeGb" => Key::TranscodingMinFreeGb,
                _ => Key::TranscodingHevcOutput,
            })?;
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
        if let Some(t) = &p.tuning {
            let text = serde_json::to_string(t).map_err(|e| EngineError::Io(e.to_string()))?;
            st.set_string(Key::TranscodingTuning, &text, now)?;
            self.apply_tuning();
        }
        if let Some(v) = p.enabled {
            st.set_bool(Key::TranscodingEnabled, v, now)?;
        }
        self.audit(s, "transcoding", &p);
        self.transcoding_view(s)
    }

    /// What the administrator decided about the card.
    fn transcoding_tuning(&self) -> engine_ffmpeg::hw::Tuning {
        let text = self.settings().get_string(Key::TranscodingTuning);
        text.ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Hands the stored choice to the converter: at the start and after every change.
    pub fn apply_tuning(&self) {
        if let Some(t) = &self.inner.transcoder {
            t.tune(self.transcoding_tuning());
        }
    }

    fn check_tuning(&self, t: &engine_ffmpeg::hw::Tuning) -> Result<()> {
        if let Some(c) = t
            .card
            .as_deref()
            .filter(|c| !matches!(*c, "none" | "nvenc"))
        {
            // Only what the scan of this machine found; the word never reaches a command.
            let found = self
                .inner
                .transcoder
                .as_ref()
                .and_then(engine_ffmpeg::TranscodeManager::hardware_report)
                .is_some_and(|r| r.devices.iter().any(|d| d.node.as_deref() == Some(c)));
            if !found {
                return Err(EngineError::invalid("card", "this server has no such card"));
            }
        }
        let known = |c: &String| engine_ffmpeg::hw::DECODERS.contains(&c.as_str());
        if t.decode_off.len() > 16 || !t.decode_off.iter().all(known) {
            return Err(EngineError::invalid("decodeOff", "unknown codec"));
        }
        if t.ahead_seconds.is_some_and(|s| !(10..=300).contains(&s)) {
            return Err(EngineError::invalid("aheadSeconds", "10 to 300"));
        }
        let presets = engine_ffmpeg::hw::PRESETS;
        if t.cpu_preset
            .as_deref()
            .is_some_and(|p| !presets.contains(&p))
        {
            return Err(EngineError::invalid("cpuPreset", "unknown"));
        }
        if t.cpu_crf.is_some_and(|c| !(16..=32).contains(&c)) {
            return Err(EngineError::invalid("cpuCrf", "16 to 32"));
        }
        if t.cpu_threads.is_some_and(|n| !(1..=64).contains(&n)) {
            return Err(EngineError::invalid("cpuThreads", "1 to 64"));
        }
        Ok(())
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
        t.start_hardware_test(true);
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

    /// A new install has no limit rows, and lets the hardware decide HEVC.
    #[test]
    fn a_fresh_install_follows_the_hardware() {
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

    /// The list stays short, a song is not on it, and a conversion that finds no place says so until
    /// it does.
    #[test]
    fn the_decision_list_is_short_and_names_a_full_server() {
        let (f, c) = core();
        c.settings()
            .set_bool(Key::TranscodingEnabled, true, 1)
            .unwrap();
        let person = engine_domain::UserRepo::create(
            &f,
            engine_domain::NewUser {
                name: "ada".into(),
                password_hash: None,
                policy: Default::default(),
                now: 1,
            },
        )
        .unwrap();
        let s = Session::of_user(person);
        let source = |kind| SourceView {
            file: engine_domain::FileRow {
                id: Id::from_bytes([1; 16]),
                dir_id: Id::from_bytes([2; 16]),
                name: "a.mkv".into(),
                size: 1,
                mtime_ns: 1,
                kind,
                item_id: None,
                part_no: None,
                version_label: None,
                probe_tier: 1,
                missing_since: None,
                unreadable_since: None,
                inode: None,
            },
            info: None,
            external: vec![],
            path: None,
            disc_parts: vec![],
            cue: None,
            wish: None,
        };
        let note = |n: u8, kind| {
            c.note_decision(
                &s,
                Decided {
                    api: "swiftly",
                    play_session: &format!("p{n}"),
                    item: Id::from_bytes([n; 16]),
                    source: &source(kind),
                    method: method::PICTURE_CONVERTED,
                    limit_asked: Some(1),
                    limit: Some(1),
                    reasons: vec!["bitrate_unknown"],
                    conversion_on: true,
                },
            );
        };
        note(200, FileKind::Audio);
        assert!(c.decisions().is_empty());
        for n in 0..60 {
            note(n, FileKind::Video);
        }
        assert_eq!(c.decisions().len(), MAX_DECISIONS);
        let newest = || c.decided(&s).remove(0);
        assert_eq!(
            (newest().bitrate, newest().bitrate_source),
            (None, "unknown")
        );
        c.note_slot(&s, "p59", false);
        assert_eq!(newest().reasons, ["bitrate_unknown", "no_free_slot"]);
        c.note_slot(&s, "p59", true);
        assert_eq!(newest().reasons, ["bitrate_unknown"]);
    }
}
