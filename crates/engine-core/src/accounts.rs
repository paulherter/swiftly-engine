//! Accounts and credentials: API keys, passwords, PIN, policy, users, devices.
//! Every call checks the caller here (SECURITY.md 2.13): a user's own record or an
//! administrator; nothing else.

use engine_auth::password::{MAX_PASSWORD_BYTES, MAX_USERNAME_CHARS};
use engine_auth::{fresh_id, generate_secret, hash_password, hash_token};
use engine_domain::{ApiKey, Device, EngineError, Id, NewUser, Policy, Result, User, still_waits};
use swiftly_proto::auth::RedactedString;

use crate::{Core, Session};

const PIN_LOCK_AFTER: u32 = 5;
const PIN_LOCK_MS: i64 = 15 * 60_000;
/// 2020-09-13. A clock before this is not set yet (a board without a clock battery starts in 1970).
const CLOCK_SET_MS: i64 = 1_600_000_000_000;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// The whole `_DisplayPreferences` map of one user.
const MAX_DISPLAY_PREFS_BYTES: usize = 128 * 1024;
/// Key of the per-client display preferences inside `User.config` (not a Jellyfin field).
pub const DISPLAY_PREFS_KEY: &str = "_DisplayPreferences";
/// The person's own home order and hidden rows (`GET|PUT|DELETE /me/home-layout`).
pub const HOME_LAYOUT_KEY: &str = "_HomeLayout";
/// Key of the web page's display language inside `User.config` (not a Jellyfin field).
const LANGUAGE_KEY: &str = "SwiftlyLanguage";
/// The requests whose "is here" card on the start page this person closed (not a Jellyfin field).
pub const ARRIVALS_KEY: &str = "_ArrivalsClosed";
/// When this person's start page first asked for arrivals (Unix ms): what was here by then is no news.
const ARRIVALS_SINCE_KEY: &str = "_ArrivalsSince";
/// The cards in the web pages that lead to the apps, each closed on its own (not Jellyfin fields).
pub const APP_CARD_KEYS: [&str; 2] = ["_PlayerCardClosed", "_MusicCardClosed"];
/// The start page looks at the newest requests only: what fell off the end of this list never comes back.
const MAX_ARRIVALS: usize = 64;
const SUBTITLE_MODES: [&str; 5] = ["Default", "Always", "OnlyForced", "None", "Smart"];
const UI_LANGUAGES: [&str; 3] = ["auto", "de", "en"];

fn display_key(client: &str, id: &str) -> String {
    format!(
        "{}|{}",
        client.to_ascii_lowercase(),
        id.to_ascii_lowercase()
    )
}

fn busy(ms: i64) -> EngineError {
    EngineError::Busy {
        retry_after: std::time::Duration::from_millis(ms.max(1) as u64),
    }
}

/// A PIN is 4 to 6 digits.
pub fn valid_pin(pin: &str) -> bool {
    (4..=6).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

/// The values of the subtitle look kept per account (`/me/settings`).
const SUB_SIZES: &[&str] = &["small", "normal", "large"];
const SUB_COLOURS: &[&str] = &["white", "yellow", "grey"];
const SUB_POSITIONS: &[&str] = &["bottom", "raised"];

/// How long a new API key stays listable (Seerr creates a key, then lists it).
const FRESH_KEY_MS: i64 = 120_000;

impl Core {
    /// The engine user an id from a client stands for: an engine user id as is, an old id kept from an
    /// import (Jellyfin GUID) mapped to its user, anything else unchanged. The ONE place that resolves
    /// aliases; handlers and the Seerr bridge call it instead of comparing ids themselves.
    pub fn resolve_user(&self, id: Id) -> Id {
        match self.r().users.get(id) {
            Ok(Some(_)) => id,
            _ => self.r().users.by_alias(id).ok().flatten().unwrap_or(id),
        }
    }

    /// Every id a user is known by: the engine id first, then the old ids (oldest first).
    pub fn user_ids(&self, user: Id) -> Vec<Id> {
        let mut ids = vec![user];
        ids.extend(self.r().users.aliases(user).unwrap_or_default());
        ids
    }

    /// The id clients see for a user: the oldest kept id (the Jellyfin GUID of an imported user), so
    /// apps and Seerr that stored it recognise the user in `AuthenticateByName`; else the engine id.
    pub fn public_user_id(&self, user: Id) -> Id {
        self.r()
            .users
            .aliases(user)
            .ok()
            .and_then(|a| a.into_iter().next())
            .unwrap_or(user)
    }

    fn self_or_admin(&self, s: &Session, user: Id) -> Result<User> {
        let user = self.resolve_user(user);
        // Credentials and settings need a password session, not a PIN session.
        if s.device.pin_login {
            return Err(EngineError::Forbidden);
        }
        if user != s.user.id && !s.user.policy.is_administrator {
            return Err(EngineError::Forbidden);
        }
        self.r().users.get(user)?.ok_or(EngineError::NotFound)
    }

    /// Like `self_or_admin` for display preferences: also allowed on a PIN session, for the own
    /// user; another user's only for a password session of an administrator.
    fn prefs_user(&self, s: &Session, user: Id) -> Result<User> {
        let user = self.resolve_user(user);
        if user != s.user.id && !s.is_admin() {
            return Err(EngineError::Forbidden);
        }
        self.r().users.get(user)?.ok_or(EngineError::NotFound)
    }

    fn enabled_admins_other_than(&self, id: Id) -> Result<usize> {
        Ok(self
            .r()
            .users
            .list()?
            .iter()
            .filter(|u| u.id != id && u.policy.is_administrator && !u.policy.is_disabled)
            .count())
    }

    /// Signs the user out of every device except `keep` and drops their live sessions.
    pub(crate) fn revoke_devices(&self, user: Id, keep: Option<Id>) -> Result<u32> {
        let ids: Vec<Id> = self
            .r()
            .devices
            .list_seen_since(0)?
            .into_iter()
            .filter(|d| d.user_id == user && Some(d.id) != keep)
            .map(|d| d.id)
            .collect();
        // Rows first (SEC-10): anything that signs in or registers after this fails its check;
        // what registered before is closed by `forget_devices`.
        self.inner.qc.forget_user(user);
        let n = self.r().devices.delete_for_user(user, keep)?;
        self.forget_devices(&ids);
        self.kill_transcodes(user);
        Ok(n)
    }

    // ---- API keys ----

    /// `GET /Auth/Keys` (administrator). The keys themselves are not stored, only their hash.
    pub fn api_keys(&self, s: &Session) -> Result<Vec<ApiKey>> {
        self.require_admin(s)?;
        self.r().api_keys.list()
    }

    /// `POST /Auth/Keys?app=`: the new key is returned once and never again.
    pub fn create_api_key(&self, s: &Session, app: &str) -> Result<(ApiKey, RedactedString)> {
        self.require_admin(s)?;
        let app = app.trim();
        if app.is_empty() || app.chars().count() > 100 {
            return Err(EngineError::invalid("app", "needs 1 to 100 characters"));
        }
        let now = self.now();
        self.inner
            .login_limit
            .check(&format!("keys:{}", s.user.id), self.steady_now())
            .map_err(busy)?;
        let key = generate_secret();
        let row = self.r().api_keys.create(ApiKey {
            id: fresh_id(),
            name: app.to_owned(),
            key_hash: hash_token(key.expose()),
            created_at: now,
            last_used_at: None,
        })?;
        if let Ok(mut m) = self.inner.fresh_keys.lock() {
            m.retain(|_, (_, until)| *until > now);
            m.insert(row.id, (key.expose().to_owned(), now + FRESH_KEY_MS));
        }
        Ok((row, key))
    }

    /// The key text of a key made in the last two minutes (held in RAM only), for `GET /Auth/Keys`.
    pub fn fresh_api_key(&self, id: Id) -> Option<String> {
        let now = self.now();
        let mut m = self.inner.fresh_keys.lock().ok()?;
        m.retain(|_, (_, until)| *until > now);
        m.get(&id).map(|(k, _)| k.clone())
    }

    /// `DELETE /Auth/Keys/{key}`: the key itself names the row.
    pub fn delete_api_key(&self, s: &Session, key: &str) -> Result<()> {
        self.require_admin(s)?;
        let row = self
            .r()
            .api_keys
            .by_hash(&hash_token(key))?
            .ok_or(EngineError::NotFound)?;
        self.r().api_keys.delete(row.id)?;
        // A key's sockets and play sessions use the key row's id as their device id.
        self.forget_devices(&[row.id]);
        Ok(())
    }

    /// `DELETE /swiftly/v1/admin/api-keys/{id}`: the same revoke, named by the row's id (the key
    /// itself is never stored, so the admin page can not send it).
    pub fn revoke_api_key(&self, s: &Session, id: Id) -> Result<()> {
        self.require_admin(s)?;
        self.r().api_keys.delete(id)?;
        self.forget_devices(&[id]);
        Ok(())
    }

    /// The first enabled administrator.
    fn first_admin(&self) -> Result<User> {
        self.r()
            .users
            .list()?
            .into_iter()
            .find(|u| u.policy.is_administrator && !u.policy.is_disabled)
            .ok_or(EngineError::Unauthenticated)
    }

    /// A session for work the server does on an administrator's behalf after an admin-made
    /// inbound webhook (never stored, never a sign-in).
    pub fn service_session(&self) -> Result<Session> {
        let user = self.first_admin()?;
        let now = self.now();
        let device = Device {
            id: fresh_id(),
            user_id: user.id,
            device_id: "inbound-webhook".to_owned(),
            name: "Inbound webhook".to_owned(),
            app: "Inbound webhook".to_owned(),
            app_version: String::new(),
            token_hash: String::new(),
            created_at: now,
            last_seen_at: now,
            last_ip: None,
            pin_login: false,
        };
        Ok(Session { user, device })
    }

    /// A token that is an API key acts as the first enabled administrator (Jellyfin keys are
    /// administrator level). The device is made up and never stored.
    pub(crate) fn authenticate_key(&self, token: &str) -> Result<Session> {
        let key = self
            .r()
            .api_keys
            .by_hash(&hash_token(token))?
            .ok_or(EngineError::Unauthenticated)?;
        let user = self.first_admin()?;
        let now = self.now();
        // `last_used_at` at most once a minute.
        let due = {
            let mut m = self
                .inner
                .key_touch
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let due = m.get(&key.id).is_none_or(|t| now - t >= 60_000);
            if due {
                m.insert(key.id, now);
            }
            due
        };
        if due {
            let _ = self.r().api_keys.mark_used(key.id, now);
        }
        let device = Device {
            id: key.id,
            user_id: user.id,
            device_id: format!("{}{}", crate::session::API_KEY_DEVICE_PREFIX, key.id),
            name: key.name.clone(),
            app: key.name,
            app_version: String::new(),
            token_hash: key.key_hash,
            created_at: key.created_at,
            last_seen_at: now,
            last_ip: None,
            pin_login: false,
        };
        Ok(Session { user, device })
    }

    // ---- passwords and PIN ----

    /// `POST /Users/{id}/Password`. A user changes their own password with the current one; an
    /// administrator may set or (`reset`) clear anybody's. Every other device of that user is
    /// signed out (SEC-09).
    pub fn change_password(
        &self,
        s: &Session,
        user: Id,
        current: Option<&str>,
        new_password: &str,
        reset: bool,
    ) -> Result<()> {
        let target = self.self_or_admin(s, user)?;
        let user = target.id;
        let now = self.now();
        self.inner
            .login_limit
            .check(&format!("pw:{}", s.user.id), self.steady_now())
            .map_err(busy)?;
        let admin_acting = s.user.policy.is_administrator && user != s.user.id;
        let hash = if reset {
            // Only an administrator resets, never an administrator's password and never your own.
            if !s.user.policy.is_administrator
                || target.policy.is_administrator
                || user == s.user.id
            {
                return Err(EngineError::Forbidden);
            }
            None
        } else {
            if new_password.is_empty() {
                return Err(EngineError::invalid("password", "empty"));
            }
            engine_auth::check_new_password(new_password)?;
            if !admin_acting && target.password_hash.is_some() {
                let current = current.unwrap_or("");
                if current.len() > MAX_PASSWORD_BYTES
                    || !engine_auth::try_verify_password_or_dummy(
                        target.password_hash.as_deref(),
                        current,
                    )?
                {
                    return Err(EngineError::Forbidden);
                }
            }
            Some(hash_password(new_password)?)
        };
        self.r().users.set_password_hash(user, hash.clone())?;
        match &hash {
            Some(h) if !reset => self.vault_remember(user, new_password, h),
            _ => self.vault_forget(user),
        }
        self.vault_forget_apps(user)?;
        self.password_chosen(user)?;
        // A reset to no password leaves the link open: that is how the person gets in, and nobody else.
        if let Some(invites) = &self.inner.invites {
            if hash.is_some() {
                invites.close_invites(user, now)?;
            } else if invites.has_open_invite(user, now)? {
                self.wait_for_link(&User {
                    password_hash: None,
                    ..target.clone()
                })?;
            }
        }
        let keep = (user == s.user.id).then_some(s.device.id);
        self.revoke_devices(user, keep)?;
        self.end_other_streams(user, keep);
        Ok(())
    }

    /// `POST /admin/users/{id}/password`: an administrator gives somebody else a new password.
    /// Every device of that person is signed out, and a lock from guessing the old one ends.
    /// The own password needs the old one (`change_password`).
    pub fn admin_set_password(&self, s: &Session, id: Id, new_password: &str) -> Result<()> {
        self.require_admin(s)?;
        let target = self
            .r()
            .users
            .get(self.resolve_user(id))?
            .ok_or(EngineError::NotFound)?;
        if target.id == s.user.id {
            return Err(EngineError::Forbidden);
        }
        self.change_password(s, target.id, None, new_password, false)?;
        self.admin_unlock_user(s, target.id)?;
        self.audit(s, "password", &target.name);
        Ok(())
    }

    /// `POST /Users/{id}/EasyPassword`: sets (4 to 6 digits) or clears the PIN.
    pub fn set_pin(
        &self,
        s: &Session,
        user: Id,
        pin: Option<&str>,
        current_password: Option<&str>,
    ) -> Result<()> {
        let target = self.self_or_admin(s, user)?;
        // An imported person's app names them by their old id.
        let user = target.id;
        // Your own PIN needs your password (an administrator may set another user's).
        if user == s.user.id && target.password_hash.is_some() {
            let current = current_password.unwrap_or("");
            if current.len() > MAX_PASSWORD_BYTES
                || !engine_auth::try_verify_password_or_dummy(
                    target.password_hash.as_deref(),
                    current,
                )?
            {
                return Err(EngineError::Forbidden);
            }
        }
        let hash = match pin {
            Some(p) if valid_pin(p) => Some(hash_password(p)?),
            Some(_) => return Err(EngineError::invalid("pin", "needs 4 to 6 digits")),
            None => None,
        };
        self.r().users.set_pin_hash(user, hash)?;
        self.r().users.set_locked_until(user, None)?;
        self.pin_fails().remove(&user);
        Ok(())
    }

    pub(crate) fn pin_fails(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<Id, u32>> {
        self.inner
            .pin_fails
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// `Busy` with the time left while the PIN of `user` is locked (SEC-89: LOCAL too). A lock that
    /// lies further away than any was set while the clock ran ahead: it holds for the usual time,
    /// counted from the first try. That end is only remembered, never stored: with a clock that is
    /// behind for a moment after a start, the stored lock must count again as soon as it is right.
    pub(crate) fn pin_gate(&self, user: &User, now: i64) -> Result<()> {
        match user.locked_until {
            Some(until) if until > now => {
                let mut end = until;
                if now >= CLOCK_SET_MS && !still_waits(until, now, PIN_LOCK_MS) {
                    let mut seen = self
                        .inner
                        .pin_ahead
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let known = seen.entry(user.id).or_insert((until, now + PIN_LOCK_MS));
                    // Another lock, or the clock went back once more.
                    if known.0 != until || known.1 > now + PIN_LOCK_MS {
                        *known = (until, now + PIN_LOCK_MS);
                    }
                    end = known.1;
                }
                if end > now {
                    return Err(busy(end - now));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn pin_failed(&self, user: Id, now: i64) -> Result<()> {
        let n = {
            let mut m = self.pin_fails();
            let e = m.entry(user).or_insert(0);
            *e += 1;
            *e
        };
        if n >= PIN_LOCK_AFTER {
            self.pin_fails().remove(&user);
            self.r()
                .users
                .set_locked_until(user, Some(now + PIN_LOCK_MS))?;
        }
        Ok(())
    }

    pub(crate) fn pin_ok(&self, user: Id) -> Result<()> {
        self.pin_fails().remove(&user);
        self.r().users.set_locked_until(user, None)
    }

    // ---- users ----

    /// `POST /Users/{id}/Policy` (administrator). The last enabled administrator can neither
    /// lose the role nor be disabled.
    pub fn set_policy(&self, s: &Session, user: Id, policy: Policy) -> Result<()> {
        self.edit_policy(s, user, |p| {
            *p = policy;
            Ok(())
        })
    }

    /// [`Core::set_policy`] for some rights only: read, changed and stored in one turn, so two changes
    /// at the same moment both stay.
    pub fn edit_policy(
        &self,
        s: &Session,
        user: Id,
        edit: impl FnOnce(&mut Policy) -> Result<()>,
    ) -> Result<()> {
        self.require_admin(s)?;
        let _guard = self
            .inner
            .admin_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // The session was read before the lock: who lost the role meanwhile changes nothing any more.
        let acting = self.r().users.get(s.user.id)?.map(|u| u.policy);
        if !acting.is_some_and(|p| p.is_administrator && !p.is_disabled) {
            return Err(EngineError::Forbidden);
        }
        let target = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        let mut policy = target.policy.clone();
        edit(&mut policy)?;
        if policy.is_administrator && policy.is_disabled {
            return Err(EngineError::Forbidden);
        }
        // Never an administrator without a password (SEC-90).
        if policy.is_administrator
            && !target.policy.is_administrator
            && target.password_hash.is_none()
        {
            return Err(EngineError::Forbidden);
        }
        let was_active_admin = target.policy.is_administrator && !target.policy.is_disabled;
        if was_active_admin
            && !policy.is_administrator
            && self.enabled_admins_other_than(user)? == 0
        {
            return Err(EngineError::Forbidden);
        }
        let changed = target.policy != policy;
        if changed {
            self.audit(s, "policy", &(&target.name, &policy));
        }
        self.r().users.set_policy(user, policy.clone())?;
        self.forget_next_up(user);
        if changed {
            // Sockets reconnect and are filtered by the new policy.
            self.inner.hub.close_user(
                user,
                engine_hub::Close {
                    code: engine_hub::CLOSE_REVOKED,
                    reason: "policy changed",
                },
            );
        }
        if target.policy.enable_transcoding && !policy.enable_transcoding {
            self.kill_transcodes(user);
        }
        if policy.is_disabled {
            self.revoke_devices(user, None)?;
        }
        // What is running right now, not only the next request.
        self.end_lost_reach(&User { policy, ..target });
        Ok(())
    }

    /// `PUT /admin/users/{id}/role`: an administrator gives somebody else the role or takes it. Nobody
    /// takes it from themselves, so with [`Core::edit_policy`] one always stays. Every request reads
    /// the role anew: a sign-in from before has it, or has lost it, at once.
    pub fn set_administrator(&self, s: &Session, id: Id, on: bool) -> Result<()> {
        self.require_admin(s)?;
        let user = self.resolve_user(id);
        if user == s.user.id {
            return Err(EngineError::Forbidden);
        }
        let target = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        if on && target.password_hash.is_none() {
            return Err(EngineError::invalid("password", "needs a password first"));
        }
        if on && target.policy.is_disabled {
            return Err(EngineError::invalid("isDisabled", "is locked"));
        }
        self.edit_policy(s, user, |p| {
            // Signed out while this waited for its turn.
            if !self.session_alive(s) {
                return Err(EngineError::Unauthenticated);
            }
            p.is_administrator = on;
            Ok(())
        })
    }

    /// `POST /Users/{id}/Configuration`: display preferences, own or any as administrator.
    pub fn set_user_config(&self, s: &Session, user: Id, config: serde_json::Value) -> Result<()> {
        // An imported person's app names them by their old id.
        let user = self.self_or_admin(s, user)?.id;
        if !config.is_object() {
            return Err(EngineError::invalid("configuration", "not an object"));
        }
        if config.to_string().len() > MAX_CONFIG_BYTES {
            return Err(EngineError::invalid("configuration", "too large"));
        }
        let mut config = config;
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // Display preferences live beside the configuration and survive its replacement; a
        // client-supplied copy is never trusted.
        let old = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        if let Some(obj) = config.as_object_mut() {
            obj.remove(DISPLAY_PREFS_KEY);
            if let Some(keep) = old.config.get(DISPLAY_PREFS_KEY) {
                obj.insert(DISPLAY_PREFS_KEY.to_owned(), keep.clone());
            }
            obj.remove(HOME_LAYOUT_KEY);
            if let Some(keep) = old.config.get(HOME_LAYOUT_KEY) {
                obj.insert(HOME_LAYOUT_KEY.to_owned(), keep.clone());
            }
            obj.remove(ARRIVALS_KEY);
            if let Some(keep) = old.config.get(ARRIVALS_KEY) {
                obj.insert(ARRIVALS_KEY.to_owned(), keep.clone());
            }
            obj.remove(ARRIVALS_SINCE_KEY);
            if let Some(keep) = old.config.get(ARRIVALS_SINCE_KEY) {
                obj.insert(ARRIVALS_SINCE_KEY.to_owned(), keep.clone());
            }
            for key in APP_CARD_KEYS {
                obj.remove(key);
                if let Some(keep) = old.config.get(key) {
                    obj.insert(key.to_owned(), keep.clone());
                }
            }
            obj.remove(crate::TRACKS_KEY);
            if let Some(keep) = old.config.get(crate::TRACKS_KEY) {
                obj.insert(crate::TRACKS_KEY.to_owned(), keep.clone());
            }
            obj.remove(LANGUAGE_KEY);
            if let Some(keep) = old.config.get(LANGUAGE_KEY) {
                obj.insert(LANGUAGE_KEY.to_owned(), keep.clone());
            }
        }
        self.r().users.set_config(user, config)
    }

    /// The own playback and language settings of the web page (`GET /me/settings`): the Jellyfin
    /// configuration fields plus `language` (`auto`, `de`, `en`). Missing values read as defaults.
    pub fn my_settings(&self, s: &Session) -> Result<serde_json::Value> {
        let u = self.prefs_user(s, s.user.id)?;
        let text = |k: &str| u.config.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        let flag = |k: &str| u.config.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        let mode = text("SubtitleMode")
            .filter(|m| SUBTITLE_MODES.contains(&m.as_str()))
            .unwrap_or_else(|| "Default".to_owned());
        let language = text(LANGUAGE_KEY)
            .filter(|l| UI_LANGUAGES.contains(&l.as_str()))
            .unwrap_or_else(|| "auto".to_owned());
        // The subtitle look of this account (null = never chosen, the client keeps its own value).
        let pick = |k: &str, allowed: &[&str]| text(k).filter(|v| allowed.contains(&v.as_str()));
        Ok(serde_json::json!({
            "subtitleMode": mode,
            "subtitleLanguagePreference": text("SubtitleLanguagePreference").filter(|l| !l.is_empty()),
            "audioLanguagePreference": text("AudioLanguagePreference").filter(|l| !l.is_empty()),
            "enableNextEpisodeAutoPlay": u.config.get("EnableNextEpisodeAutoPlay").and_then(|v| v.as_bool()).unwrap_or(true),
            // The skip button always shows; jumping over the intro by itself is off until chosen.
            "autoSkipIntro": flag("SwiftlyAutoSkipIntro"),
            "rememberAudioSelections": flag("RememberAudioSelections"),
            "rememberSubtitleSelections": flag("RememberSubtitleSelections"),
            "language": language,
            "subtitleSize": pick("SwiftlySubtitleSize", SUB_SIZES),
            "subtitleColour": pick("SwiftlySubtitleColour", SUB_COLOURS),
            "subtitleBackground": u.config.get("SwiftlySubtitleBackground").and_then(|v| v.as_bool()),
            "subtitlePosition": pick("SwiftlySubtitlePosition", SUB_POSITIONS),
            "arrivalsClosed": u.config.get(ARRIVALS_KEY).filter(|l| l.is_array()).cloned().unwrap_or_else(|| serde_json::json!([])),
            "arrivalsSince": u.config.get(ARRIVALS_SINCE_KEY).and_then(serde_json::Value::as_i64),
            "playerCardClosed": flag(APP_CARD_KEYS[0]),
            "musicCardClosed": flag(APP_CARD_KEYS[1]),
            "hasPin": u.pin_hash.is_some(),
            "hasAvatar": self.avatar(u.id).is_some(),
            "avatarTag": self.avatar_tag(u.id),
        }))
    }

    /// `PUT /me/settings`: changes only the fields the body names, only on the caller's own
    /// record. An empty language text clears the preference; `null` on a subtitle look field
    /// (size, colour, background, position) clears it back to "not set".
    pub fn set_my_settings(
        &self,
        s: &Session,
        patch: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.prefs_user(s, s.user.id)?;
        let bad = |what: &'static str| EngineError::invalid(what, "not allowed");
        let Some(p) = patch.as_object() else {
            return Err(EngineError::invalid("settings", "not an object"));
        };
        let mut set: Vec<(&str, serde_json::Value)> = Vec::new();
        for (key, value) in p {
            match (key.as_str(), value) {
                ("subtitleMode", serde_json::Value::String(m))
                    if SUBTITLE_MODES.contains(&m.as_str()) =>
                {
                    set.push(("SubtitleMode", value.clone()));
                }
                ("subtitleLanguagePreference" | "audioLanguagePreference", v) => {
                    let name = if key == "subtitleLanguagePreference" {
                        "SubtitleLanguagePreference"
                    } else {
                        "AudioLanguagePreference"
                    };
                    match v {
                        serde_json::Value::Null => set.push((name, serde_json::Value::Null)),
                        serde_json::Value::String(l) => {
                            let l = l.trim();
                            if l.len() > 12
                                || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                            {
                                return Err(bad("language"));
                            }
                            set.push((
                                name,
                                if l.is_empty() {
                                    serde_json::Value::Null
                                } else {
                                    serde_json::Value::String(l.to_ascii_lowercase())
                                },
                            ));
                        }
                        _ => return Err(bad("language")),
                    }
                }
                ("enableNextEpisodeAutoPlay", serde_json::Value::Bool(_)) => {
                    set.push(("EnableNextEpisodeAutoPlay", value.clone()));
                }
                ("autoSkipIntro", serde_json::Value::Bool(_)) => {
                    set.push(("SwiftlyAutoSkipIntro", value.clone()));
                }
                ("playerCardClosed", serde_json::Value::Bool(_)) => {
                    set.push((APP_CARD_KEYS[0], value.clone()));
                }
                ("musicCardClosed", serde_json::Value::Bool(_)) => {
                    set.push((APP_CARD_KEYS[1], value.clone()));
                }
                ("rememberAudioSelections", serde_json::Value::Bool(_)) => {
                    set.push(("RememberAudioSelections", value.clone()));
                }
                ("rememberSubtitleSelections", serde_json::Value::Bool(_)) => {
                    set.push(("RememberSubtitleSelections", value.clone()));
                }
                // null = never chosen: the stored value goes, the client uses its default again.
                (
                    "subtitleSize" | "subtitleColour" | "subtitleBackground" | "subtitlePosition",
                    serde_json::Value::Null,
                ) => {
                    let name = match key.as_str() {
                        "subtitleSize" => "SwiftlySubtitleSize",
                        "subtitleColour" => "SwiftlySubtitleColour",
                        "subtitleBackground" => "SwiftlySubtitleBackground",
                        _ => "SwiftlySubtitlePosition",
                    };
                    set.push((name, serde_json::Value::Null));
                }
                ("subtitleSize", serde_json::Value::String(v))
                    if SUB_SIZES.contains(&v.as_str()) =>
                {
                    set.push(("SwiftlySubtitleSize", value.clone()));
                }
                ("subtitleColour", serde_json::Value::String(v))
                    if SUB_COLOURS.contains(&v.as_str()) =>
                {
                    set.push(("SwiftlySubtitleColour", value.clone()));
                }
                ("subtitleBackground", serde_json::Value::Bool(_)) => {
                    set.push(("SwiftlySubtitleBackground", value.clone()));
                }
                ("subtitlePosition", serde_json::Value::String(v))
                    if SUB_POSITIONS.contains(&v.as_str()) =>
                {
                    set.push(("SwiftlySubtitlePosition", value.clone()));
                }
                // Request ids (ours, or the numbers of a connected Seerr), the newest last.
                ("arrivalsClosed", serde_json::Value::Array(l)) => {
                    let good = |v: &serde_json::Value| {
                        v.as_str().is_some_and(|s| {
                            (1..=64).contains(&s.len())
                                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                        })
                    };
                    if l.len() > MAX_ARRIVALS || !l.iter().all(good) {
                        return Err(bad("arrivalsClosed"));
                    }
                    set.push((ARRIVALS_KEY, value.clone()));
                }
                // From now on. The time is the server's, and the first one stays.
                ("arrivalsSince", serde_json::Value::Bool(true)) => {
                    set.push((ARRIVALS_SINCE_KEY, self.now().into()));
                }
                ("language", serde_json::Value::String(l))
                    if UI_LANGUAGES.contains(&l.as_str()) =>
                {
                    set.push((LANGUAGE_KEY, value.clone()));
                }
                _ => return Err(EngineError::invalid("settings", "unknown or wrong field")),
            }
        }
        {
            let _g = self
                .inner
                .prefs_lock
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let u = self
                .r()
                .users
                .get(s.user.id)?
                .ok_or(EngineError::NotFound)?;
            let mut config = if u.config.is_object() {
                u.config.clone()
            } else {
                serde_json::json!({})
            };
            // Whoever picks a language here means it: Jellyfin's switch "play the default track",
            // which an import or an app may have left on, would beat it.
            if set
                .iter()
                .any(|(k, v)| *k == "AudioLanguagePreference" && !v.is_null())
            {
                set.push(("PlayDefaultAudioTrack", serde_json::Value::Bool(false)));
            }
            if let Some(obj) = config.as_object_mut() {
                for (k, v) in set {
                    if k == ARRIVALS_SINCE_KEY && obj.contains_key(k) {
                        continue;
                    }
                    if v.is_null() {
                        obj.remove(k);
                    } else {
                        obj.insert(k.to_owned(), v);
                    }
                }
            }
            self.r().users.set_config(s.user.id, config)?;
        }
        self.my_settings(s)
    }

    /// `GET /me/home-layout`: the order and the hidden rows of this person's home. Empty when the
    /// person never changed it (the client then shows its default order).
    pub fn home_layout(&self, s: &Session) -> Result<serde_json::Value> {
        let u = self.prefs_user(s, s.user.id)?;
        let sections = u
            .config
            .get(HOME_LAYOUT_KEY)
            .and_then(|l| l.get("sections"))
            .cloned()
            .filter(serde_json::Value::is_array)
            .unwrap_or_else(|| serde_json::json!([]));
        Ok(serde_json::json!({ "sections": sections }))
    }

    /// `PUT /me/home-layout` (`None` = reset to the default): stores the whole list. At most 64
    /// rows, each id 1 to 64 characters of letters, digits, `:`, `-`, `_`, no id twice. The ids
    /// are the client's names for its rows (`continue`, `nextUp`, `latest:<library id>`, ...);
    /// the server keeps ids it does not know, so a newer client's rows survive an older one.
    pub fn set_home_layout(
        &self,
        s: &Session,
        layout: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let bad = || EngineError::invalid("sections", "bad home layout");
        let stored = match layout {
            None => None,
            Some(v) => {
                let list = v
                    .get("sections")
                    .and_then(|l| l.as_array())
                    .ok_or_else(bad)?;
                if list.len() > 64 {
                    return Err(bad());
                }
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::with_capacity(list.len());
                for row in list {
                    let id = row.get("id").and_then(|i| i.as_str()).ok_or_else(bad)?;
                    let hidden = match row.get("hidden") {
                        None => false,
                        Some(h) => h.as_bool().ok_or_else(bad)?,
                    };
                    let ok = (1..=64).contains(&id.len())
                        && id
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'));
                    if !ok || !seen.insert(id.to_owned()) {
                        return Err(bad());
                    }
                    out.push(serde_json::json!({ "id": id, "hidden": hidden }));
                }
                Some(serde_json::json!({ "sections": out }))
            }
        };
        {
            let _g = self
                .inner
                .prefs_lock
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let u = self
                .r()
                .users
                .get(s.user.id)?
                .ok_or(EngineError::NotFound)?;
            let mut config = if u.config.is_object() {
                u.config.clone()
            } else {
                serde_json::json!({})
            };
            if let Some(obj) = config.as_object_mut() {
                match stored {
                    Some(v) => {
                        obj.insert(HOME_LAYOUT_KEY.to_owned(), v);
                    }
                    None => {
                        obj.remove(HOME_LAYOUT_KEY);
                    }
                }
            }
            self.r().users.set_config(s.user.id, config)?;
        }
        self.home_layout(s)
    }

    /// `GET /DisplayPreferences/{id}`: what this user stored for this client, `None` if nothing.
    pub fn display_prefs(
        &self,
        s: &Session,
        user: Id,
        client: &str,
        id: &str,
    ) -> Result<Option<serde_json::Value>> {
        let u = self.prefs_user(s, user)?;
        Ok(u.config
            .get(DISPLAY_PREFS_KEY)
            .and_then(|m| m.get(display_key(client, id)))
            .cloned())
    }

    /// `POST /DisplayPreferences/{id}`: stores the object per user and client. At most 64
    /// entries per user and 16 KiB per entry.
    pub fn set_display_prefs(
        &self,
        s: &Session,
        user: Id,
        client: &str,
        id: &str,
        prefs: serde_json::Value,
    ) -> Result<()> {
        // An imported person's app names them by their old Jellyfin id.
        let user = self.prefs_user(s, user)?.id;
        if !prefs.is_object() || prefs.to_string().len() > 16 * 1024 {
            return Err(EngineError::invalid("displaypreferences", "bad body"));
        }
        // Read the user under the lock so two saves never lose each other's entry.
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let u = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        let mut config = if u.config.is_object() {
            u.config.clone()
        } else {
            serde_json::json!({})
        };
        let Some(obj) = config.as_object_mut() else {
            return Ok(());
        };
        let map = obj
            .entry(DISPLAY_PREFS_KEY)
            .or_insert_with(|| serde_json::json!({}));
        if let Some(m) = map.as_object_mut() {
            let key = display_key(client, id);
            if !m.contains_key(&key) && m.len() >= 64 {
                return Err(EngineError::invalid("displaypreferences", "too many"));
            }
            m.insert(key, prefs);
            let total = serde_json::to_string(&*m).map_or(usize::MAX, |t| t.len());
            if total > MAX_DISPLAY_PREFS_BYTES {
                return Err(EngineError::invalid("displaypreferences", "too large"));
            }
        }
        self.r().users.set_config(user, config)
    }

    /// Every user (administrator): the people page of the web admin.
    pub fn admin_users(&self, s: &Session) -> Result<Vec<User>> {
        self.require_admin(s)?;
        self.r().users.list()
    }

    /// The tags in the library (administrator): suggestions for the tag lists of a person.
    pub fn library_tags(&self, s: &Session) -> Result<Vec<String>> {
        self.require_admin(s)?;
        self.r().items.all_tags()
    }

    /// `POST /Users/New` (administrator).
    pub fn create_user(&self, s: &Session, name: &str, password: Option<&str>) -> Result<User> {
        self.require_admin(s)?;
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_USERNAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(EngineError::invalid(
                "name",
                "needs 1 to 64 plain characters",
            ));
        }
        let hash = match password.filter(|p| !p.is_empty()) {
            Some(p) => {
                engine_auth::check_new_password(p)?;
                Some(hash_password(p)?)
            }
            None => None,
        };
        self.audit(s, "create user", &name);
        let user = self.r().users.create(NewUser {
            name: name.to_owned(),
            password_hash: hash,
            policy: Policy::default(),
            now: self.now(),
        })?;
        // The person's first sign-in may be a music app with a token.
        if let (Some(p), Some(h)) = (password, user.password_hash.as_deref()) {
            self.vault_remember(user.id, p, h);
        }
        Ok(user)
    }

    /// `DELETE /Users/{id}` (administrator): never yourself, never the last administrator.
    pub fn delete_user(&self, s: &Session, user: Id) -> Result<()> {
        self.require_admin(s)?;
        let _guard = self
            .inner
            .admin_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let target = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        if user == s.user.id {
            return Err(EngineError::Forbidden);
        }
        if target.policy.is_administrator
            && !target.policy.is_disabled
            && self.enabled_admins_other_than(user)? == 0
        {
            return Err(EngineError::Forbidden);
        }
        self.audit(s, "delete user", &target.name);
        self.revoke_devices(user, None)?;
        self.r().users.delete(user)?;
        self.vault_forget(user);
        if let Some(a) = &self.inner.avatars {
            a.delete(user);
        }
        Ok(())
    }

    // ---- avatars ----

    /// The user's avatar file. No session needed: clients show avatars on the login screen.
    pub fn avatar(&self, user: Id) -> Option<engine_auth::avatar::Avatar> {
        self.inner.avatars.as_ref()?.get(user)
    }

    /// `PrimaryImageTag` of a user: set only while an avatar exists.
    pub fn avatar_tag(&self, user: Id) -> Option<String> {
        self.avatar(user).map(|a| a.tag())
    }

    /// Only the user or an administrator may change an avatar.
    fn avatar_rights(&self, s: &Session, user: Id) -> Result<()> {
        if user != s.user.id {
            self.require_admin(s)?;
        }
        self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        Ok(())
    }

    pub fn set_avatar(&self, s: &Session, user: Id, bytes: &[u8]) -> Result<()> {
        self.avatar_rights(s, user)?;
        let store = self.inner.avatars.as_ref().ok_or(EngineError::NotFound)?;
        store.put(user, bytes)
    }

    pub fn delete_avatar(&self, s: &Session, user: Id) -> Result<()> {
        self.avatar_rights(s, user)?;
        let store = self.inner.avatars.as_ref().ok_or(EngineError::NotFound)?;
        if store.delete(user) {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    // ---- devices ----

    /// `GET /Devices` (administrator): every signed-in device.
    pub fn devices(&self, s: &Session) -> Result<Vec<(Device, String)>> {
        self.require_admin(s)?;
        let names: std::collections::HashMap<Id, String> = self
            .r()
            .users
            .list()?
            .into_iter()
            .map(|u| (u.id, u.name))
            .collect();
        let mut v = self.r().devices.list_seen_since(0)?;
        v.sort_by_key(|d| std::cmp::Reverse(d.last_seen_at));
        Ok(v.into_iter()
            .map(|d| {
                let n = names.get(&d.user_id).cloned().unwrap_or_default();
                (d, n)
            })
            .collect())
    }

    /// `GET /me/sign-ins`: where this person is signed in, the last used first.
    pub fn own_sign_ins(&self, s: &Session) -> Result<Vec<Device>> {
        let mut v = self.r().devices.list_seen_since(0)?;
        v.retain(|d| d.user_id == s.user.id);
        v.sort_by_key(|d| std::cmp::Reverse(d.last_seen_at));
        Ok(v)
    }

    /// `DELETE /me/sign-ins/{id}`: ends one of the person's own sign-ins, its sockets, play
    /// addresses and conversions with it. Somebody else's is not found. Like the password it needs a
    /// password session: who only knows the PIN of the living room ends nothing elsewhere.
    pub fn end_own_sign_in(&self, s: &Session, device: Id) -> Result<()> {
        if s.device.pin_login {
            return Err(EngineError::Forbidden);
        }
        let known = self
            .own_sign_ins(s)?
            .into_iter()
            .find(|d| d.id == device)
            .ok_or(EngineError::NotFound)?;
        self.r().devices.delete(device)?;
        self.kill_device_transcodes(s.user.id, device);
        self.forget_devices(&[device]);
        tracing::info!(user = %s.user.name, device = %known.name, app = %known.app, "a person signed out one of their own devices");
        Ok(())
    }

    /// `DELETE /Devices?id=<deviceId>` (administrator): signs that device out for every user.
    pub fn delete_device(&self, s: &Session, device_id: &str) -> Result<()> {
        self.require_admin(s)?;
        let found: Vec<Device> = self
            .r()
            .devices
            .list_seen_since(0)?
            .into_iter()
            .filter(|d| d.device_id == device_id)
            .collect();
        let Some(name) = found.first().map(|d| d.name.clone()) else {
            return Err(EngineError::NotFound);
        };
        let rows: Vec<Id> = found.iter().map(|d| d.id).collect();
        for id in &rows {
            self.r().devices.delete(*id)?;
        }
        for d in &found {
            self.kill_device_transcodes(d.user_id, d.id);
        }
        self.forget_devices(&rows);
        let mut people: Vec<String> = Vec::new();
        for d in &found {
            if let Some(u) = self.r().users.get(d.user_id)?
                && !people.contains(&u.name)
            {
                people.push(u.name);
            }
        }
        people.sort();
        self.audit(s, "sign out device", &(people.join(", "), name));
        Ok(())
    }

    /// `DELETE /admin/users/{id}/devices/{device}` (administrator): ends this one sign-in; others
    /// on the same device stay signed in.
    pub fn sign_out_device(&self, s: &Session, user: Id, device: Id) -> Result<()> {
        self.require_admin(s)?;
        let known = self
            .r()
            .devices
            .list_seen_since(0)?
            .into_iter()
            .find(|d| d.id == device && d.user_id == user)
            .ok_or(EngineError::NotFound)?;
        let person = self.r().users.get(user)?.map(|u| u.name);
        self.r().devices.delete(device)?;
        self.kill_device_transcodes(user, device);
        self.forget_devices(&[device]);
        self.audit(
            s,
            "sign out device",
            &(person.unwrap_or_default(), known.name),
        );
        Ok(())
    }
}
