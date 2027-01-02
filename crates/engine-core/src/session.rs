use engine_auth::password::{MAX_PASSWORD_BYTES, MAX_USERNAME_CHARS};
use engine_auth::{
    ClientAuth, LocalProvider, QcError, hash_password, issue_device_with, lookup_token,
    needs_rehash, try_verify_password, try_verify_password_or_dummy,
};
use engine_domain::{Device, EngineError, Id, Library, LibraryKind, Result, User};
use swiftly_proto::auth::RedactedString;

use crate::Core;

/// A signed-in user and the device (token row) they came with.
#[derive(Debug, Clone)]
pub struct Session {
    pub user: User,
    pub device: Device,
}

/// `device_id` of the session an API key lends: this prefix and the key row's own id.
pub(crate) const API_KEY_DEVICE_PREFIX: &str = "apikey-";

impl Session {
    /// The person without a device, to ask what their rights allow (never for a request).
    pub(crate) fn of_user(user: User) -> Session {
        let device = Device {
            id: user.id,
            user_id: user.id,
            device_id: String::new(),
            name: String::new(),
            app: String::new(),
            app_version: String::new(),
            token_hash: String::new(),
            created_at: 0,
            last_seen_at: 0,
            last_ip: None,
            pin_login: false,
        };
        Session { user, device }
    }

    /// An administrator session: the role AND a password sign-in. A PIN sign-in is never an
    /// administrator (SEC-15), whatever the account's role.
    pub fn is_admin(&self) -> bool {
        self.user.policy.is_administrator && !self.device.pin_login
    }

    /// A session carried by an API key (`authenticate_key` lends the key row as the device, with
    /// the row's own id in `device_id`). A sign-in whose client sent a `DeviceId` of that shape
    /// gets a fresh row id it cannot know in advance, so it never matches (and `issue` refuses
    /// such ids anyway).
    pub fn is_api_key(&self) -> bool {
        self.device.device_id == format!("{API_KEY_DEVICE_PREFIX}{}", self.device.id)
    }
}

/// Why an empty password or a PIN is refused where the server can not tell who is at home.
pub const HOME_UNSURE: &str = "The server can not tell for sure that you are at home. Sign in with your password. If you have none, ask an administrator.";

pub struct LoginRequest {
    pub username: String,
    pub password: Option<RedactedString>,
    pub client: ClientAuth,
    /// Client IP (rate-limit key, already grouped by /64 for IPv6 by the adapter).
    pub ip: String,
    /// LOCAL (private network / loopback) or REMOTE.
    pub local: bool,
}

pub struct LoginOk {
    pub user: User,
    pub device: Device,
    pub token: RedactedString,
}

impl LoginOk {
    /// The rule of [`Session::is_admin`] for the sign-in that was just made: what the answer tells
    /// the client is what the new session may do.
    pub fn is_admin(&self) -> bool {
        self.user.policy.is_administrator && !self.device.pin_login
    }
}

/// Name of the client the Seerr-compat sign-in registers; its devices (id prefix `seerr-`) are
/// Seerr-scoped.
pub const SEERR_APP: &str = "Seerr API";
pub const SEERR_DEVICE_PREFIX: &str = "seerr-";

fn is_seerr_scoped(d: &Device) -> bool {
    d.app == SEERR_APP && d.device_id.starts_with(SEERR_DEVICE_PREFIX)
}

/// Why a remote sign-in does not meet the walls of the whole account.
enum OwnWay {
    /// The key its own tries are counted under.
    Device(String),
    Address,
}

fn address_key(ip: &str) -> String {
    format!("address:{ip}")
}

/// Wrong tries a known device or address has before it waits like everybody else: never more than the
/// administrator allows for the account.
fn own_tries(user: &User) -> u32 {
    match u32::try_from(user.policy.login_attempts_before_lockout) {
        Ok(n) if n > 0 && !user.policy.is_administrator => n.min(LOCK_AFTER),
        _ => LOCK_AFTER,
    }
}

/// A device or an address nobody signed in from for this long is a stranger again.
const KNOWN_FOR_MS: i64 = 180 * 24 * 3600 * 1000;
const LOCK_MS: i64 = 15 * 60_000;
const LOCK_AFTER: u32 = 5;
/// Cap of the failed-login map.
const MAX_FAIL_ENTRIES: usize = 10_000;

fn busy(ms: i64) -> EngineError {
    EngineError::Busy {
        retry_after: std::time::Duration::from_millis(ms.max(1) as u64),
    }
}

impl Core {
    pub(crate) fn fails(&self) -> std::sync::MutexGuard<'_, crate::FailMap> {
        self.inner.fails.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn is_locked(&self, user: Id, ip: &str, now: i64) -> bool {
        self.fails()
            .get(&(user, ip.to_owned()))
            .is_some_and(|(_, until, _)| *until > now)
    }

    /// Counts a failed login of (user, ip); `now` is [`Core::steady_now`] here and for every lock.
    /// Entries are `(failures, locked_until, last_failure)`.
    /// The map is capped; when it is full, expired entries go first, then the OLDEST entry,
    /// and never everything at once (that would clear every active lockout).
    pub(crate) fn note_failure(&self, user: Id, ip: &str, now: i64) {
        self.note_failure_of(user, ip, now, LOCK_AFTER);
    }

    fn note_failure_of(&self, user: Id, ip: &str, now: i64, lock_after: u32) {
        let mut map = self.fails();
        let key = (user, ip.to_owned());
        if map.len() >= MAX_FAIL_ENTRIES && !map.contains_key(&key) {
            // Done with: no lock running and the last failure is older than a lock period.
            map.retain(|_, (_, until, last)| *until > now || now - *last < LOCK_MS);
            while map.len() >= MAX_FAIL_ENTRIES {
                // Unlocked entries are evicted before locked ones; within that, the oldest.
                let victim = map
                    .iter()
                    .min_by_key(|(_, (_, until, last))| (*until > now, *last))
                    .map(|(k, _)| k.clone());
                match victim {
                    Some(k) => map.remove(&k),
                    None => break,
                };
            }
        }
        let e = map.entry(key).or_insert((0, 0, now));
        if e.1 != 0 && e.1 <= now {
            *e = (0, 0, now);
        }
        e.0 += 1;
        e.2 = now;
        if e.0 >= lock_after {
            e.1 = now + LOCK_MS;
        }
    }

    pub(crate) fn clear_failures(&self, user: Id, ip: &str) {
        self.fails().remove(&(user, ip.to_owned()));
    }

    pub fn login(&self, req: LoginRequest) -> Result<LoginOk> {
        let place = req.local.into();
        self.login_from(req, place)
    }

    /// `login`; with [`crate::Place::Unsure`] the client is LOCAL, but the server can not rule out a proxy that hides
    /// somebody from outside. Then only a password opens an account: an account without one and the PIN
    /// stay closed, and the answer says why. It is the same for every name, so it tells nothing about
    /// accounts. A password works as at home, so nobody who has one is locked out.
    pub fn login_from(&self, req: LoginRequest, place: crate::Place) -> Result<LoginOk> {
        let unsure = place.doubt().is_some();
        let (now, steady) = (self.now(), self.steady_now());
        self.inner
            .login_limit
            .check(&req.ip, steady)
            .map_err(busy)?;
        if req.username.chars().count() > MAX_USERNAME_CHARS {
            return Err(EngineError::invalid("username", "too long"));
        }
        let password = req.password.as_ref().map(|p| p.expose()).unwrap_or("");
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(EngineError::invalid("password", "too long"));
        }
        let at_home = req.local && !unsure;
        let no_password = password.is_empty() || crate::accounts::valid_pin(password);
        let refused = || {
            if unsure && no_password {
                EngineError::Denied(HOME_UNSURE)
            } else {
                EngineError::Unauthenticated
            }
        };
        let user = self.r().users.by_name(&req.username)?;
        // Per account, across every remote IP (a botnet of many IPs still meets one wall). Unknown
        // names are counted the same way, so the answer does not tell which names exist. LAN
        // logins never meet this wall: otherwise anyone on the internet could lock the owner out
        // of their own server by spamming the admin name. Nor does a device or an address this
        // person signed in from before: it has its own few tries.
        let account_key = format!("acct:{}", req.username.trim().to_lowercase());
        let own = if req.local {
            None
        } else {
            self.own_way(user.as_ref(), &req.client.device_id, &req.ip, now, steady)?
        };
        if !req.local && own.is_none() {
            self.inner
                .account_limit
                .check(&account_key, steady)
                .map_err(busy)?;
        }
        // Same work for known and unknown users; a passwordless account verifies nothing.
        let stored = user.as_ref().and_then(|u| u.password_hash.as_deref());
        let hash_ok = LocalProvider::new(stored).verify(password)?;
        let Some(mut user) = user else {
            self.log_sign_in(&req, None, false);
            return Err(refused());
        };
        if user.policy.is_disabled {
            return Err(refused());
        }
        // Locked for (user, ip): the same plain 401 as a wrong password (SEC-88).
        // The account lock (after `login_attempts_before_lockout` wrong passwords) is a remote
        // wall only: the owner on the LAN always gets in with the right password.
        let locked = !req.local
            && own.is_none()
            && (self.is_locked(user.id, &req.ip, steady) || self.account_locked(user.id, steady));
        let mut ok = match &user.password_hash {
            Some(_) => hash_ok,
            // No password: LOCAL only (SEC-03) and only with an empty field: what somebody typed is
            // not right just because there is nothing to compare it with. Never for an account
            // that waits for its first password.
            None => at_home && password.is_empty() && !user.password_missing(),
        };
        // The PIN works only LOCAL, and only when the password did not match. 5 wrong tries
        // lock it for 15 minutes, LOCAL too (SEC-89).
        let mut via_pin = false;
        if !ok && at_home && !password.is_empty() && !user.password_missing() {
            match &user.pin_hash {
                // Only input shaped like a PIN is checked and counted.
                Some(pin_hash) if crate::accounts::valid_pin(password) => {
                    self.pin_gate(&user, now)?;
                    if try_verify_password(pin_hash, password)? {
                        self.pin_ok(user.id)?;
                        ok = true;
                        via_pin = true;
                    } else {
                        self.pin_failed(user.id, now)?;
                    }
                }
                // Same work when there is no PIN to check (no timing hint).
                _ => {
                    let _ = try_verify_password_or_dummy(None, password)?;
                }
            }
        }
        if !ok
            && !locked
            && let Some(known) = self.password_from_before(&user, &req, password)?
        {
            user = known;
            ok = true;
        }
        if !ok || locked {
            if let Some(way) = place.doubt()
                && !user.password_missing()
                && match &user.password_hash {
                    None if password.is_empty() => true,
                    _ => user.pin_hash.is_some() && crate::accounts::valid_pin(password),
                }
            {
                self.note_missed(way)?;
            }
            if !locked {
                self.r().users.record_login(user.id, false, now)?;
                if !req.local {
                    self.note_failure(user.id, &req.ip, steady);
                    self.note_account_failure(&user, steady);
                    self.note_address_failure(&user, &req.ip, steady);
                    if own.is_some() {
                        // Wrong is wrong: it counts for everybody else, too.
                        let _ = self.inner.account_limit.check(&account_key, steady);
                    }
                }
            }
            self.log_sign_in(&req, Some(&user), false);
            return Err(refused());
        }
        if let Some(OwnWay::Device(key)) = &own {
            self.clear_failures(user.id, key);
        }
        if let Some(OwnWay::Address) = &own {
            self.clear_failures(user.id, &address_key(&req.ip));
        }
        // The password was right: now the user's own rules (remote access, schedule, device,
        // session limit). They answer 403 with a reason, never counted as a wrong password.
        self.check_sign_in(&user, &req.client.device_id, place, now)?;
        // The limits count guesses, not sign-ins: a right password gives its hit back, so a
        // household whose devices sign in together never meets them (brute force still does).
        self.inner.login_limit.refund(&req.ip);
        if !req.local && own.is_none() {
            self.inner.account_limit.refund(&account_key);
        }
        // Who came in by an own way does not end a lock that holds back somebody else.
        if req.local || !self.is_locked(user.id, &req.ip, steady) {
            self.clear_failures(user.id, &req.ip);
        }
        if req.local || !self.account_locked(user.id, steady) {
            self.clear_account_failures(user.id);
        }
        self.r().users.record_login(user.id, true, now)?;
        if !via_pin
            && let Some(h) = &user.password_hash
            && needs_rehash(h)
        {
            self.r()
                .users
                .set_password_hash(user.id, Some(hash_password(password)?))?;
        }
        // The hash that was actually checked (read before the check), never one read later.
        if !via_pin
            && hash_ok
            && let Some(h) = &user.password_hash
        {
            self.vault_remember(user.id, password, h);
        }
        self.log_sign_in(&req, Some(&user), true);
        let ok = self.issue(user, &req.client, &req.ip, now, via_pin)?;
        if !via_pin {
            // At home the address says nothing about who comes from outside.
            let address = if req.local { "" } else { &req.ip };
            self.r()
                .devices
                .note_known(ok.user.id, &req.client.device_id, address, now)?;
        }
        Ok(ok)
    }

    /// The way past the walls that count tries of everybody for one name: a device or an address the
    /// person signed in from before. It is no easier to guess on: each has [`own_tries`], those of a
    /// device are counted here, before the check, because they may come from many addresses at once.
    fn own_way(
        &self,
        user: Option<&User>,
        device_id: &str,
        ip: &str,
        now: i64,
        steady: i64,
    ) -> Result<Option<OwnWay>> {
        // An unknown name takes the same work.
        let id = user.map_or(Id::from_bytes([0; 16]), |u| u.id);
        let known = self.known_from(id, device_id, ip, now)?;
        let Some(user) = user else {
            return Ok(None);
        };
        let key = format!("device:{device_id}");
        if known.device && !self.is_locked(id, &key, steady) {
            self.note_failure_of(id, &key, steady, own_tries(user));
            return Ok(Some(OwnWay::Device(key)));
        }
        Ok((known.address && self.address_open(id, ip, steady)).then_some(OwnWay::Address))
    }

    /// An address the person came from before still has tries of its own.
    pub(crate) fn address_open(&self, user: Id, ip: &str, steady: i64) -> bool {
        !self.is_locked(user, ip, steady) && !self.is_locked(user, &address_key(ip), steady)
    }

    pub(crate) fn note_address_failure(&self, user: &User, ip: &str, steady: i64) {
        self.note_failure_of(user.id, &address_key(ip), steady, own_tries(user));
    }

    pub(crate) fn known_from(
        &self,
        user: Id,
        device_id: &str,
        ip: &str,
        now: i64,
    ) -> Result<engine_domain::Known> {
        self.r()
            .devices
            .known(user, device_id, ip, now.saturating_sub(KNOWN_FOR_MS))
    }

    /// One activity line for a sign-in attempt (never the password, never a PIN).
    fn log_sign_in(&self, req: &LoginRequest, user: Option<&User>, ok: bool) {
        let who = user.map_or(req.username.as_str(), |u| u.name.as_str());
        let name = if ok {
            format!("{who} signed in")
        } else {
            format!("Sign-in failed for {who}")
        };
        let overview = format!(
            "{} on {} from {}",
            req.client.client, req.client.device, req.ip
        );
        self.log_activity(crate::activity::Line {
            kind: if ok {
                "AuthenticationSucceeded"
            } else {
                "AuthenticationFailed"
            },
            name: &name,
            overview: Some(&overview),
            severity: if ok { "info" } else { "warning" },
            user: user.map(|u| u.id),
            item: None,
        });
    }

    fn issue(
        &self,
        user: User,
        client: &ClientAuth,
        ip: &str,
        now: i64,
        pin: bool,
    ) -> Result<LoginOk> {
        let mut client = client.clone();
        if client.device_id.is_empty() {
            client.device_id = format!("anon-{}", engine_auth::fresh_id());
        }
        // The shape of an API key's device id is reserved: a client must never get a session
        // that looks like a key (keys skip remote-access, device, schedule and delete rules).
        if client
            .device_id
            .get(..API_KEY_DEVICE_PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(API_KEY_DEVICE_PREFIX))
        {
            return Err(EngineError::invalid("deviceId", "reserved"));
        }
        let (device, token) =
            issue_device_with(&*self.r().devices, &user, &client, Some(ip), now, pin)?;
        // Checking a password takes a while. Whoever was closed or got another password meanwhile lost
        // every sign-in then, and this one was not there yet.
        let now_is = self.r().users.get(user.id)?;
        if !now_is.is_some_and(|n| same_door(&user, &n)) {
            let _ = self.r().devices.delete(device.id);
            return Err(EngineError::Unauthenticated);
        }
        Ok(LoginOk {
            user,
            device,
            token,
        })
    }

    /// Resolves a token (header or `api_key` query) to its session. A token minted by the
    /// Seerr-compat sign-in (`SEERR_APP`) is scoped to that API: it lives in a browser cookie
    /// for 30 days, so it must not open the Jellyfin or v1 API (`authenticate_seerr` does).
    pub fn authenticate(&self, token: &str, ip: Option<&str>) -> Result<Session> {
        let s = self.authenticate_seerr(token, ip)?;
        if is_seerr_scoped(&s.device) {
            return Err(EngineError::Unauthenticated);
        }
        Ok(s)
    }

    /// Like `authenticate`, but also accepts the Seerr-scoped tokens (Seerr-compat routes only).
    pub fn authenticate_seerr(&self, token: &str, ip: Option<&str>) -> Result<Session> {
        let now = self.now();
        let device = match lookup_token(&*self.r().devices, token, ip, now) {
            Ok(d) => d,
            Err(EngineError::Unauthenticated) => return self.authenticate_key(token),
            Err(e) => return Err(e),
        };
        let user = self
            .r()
            .users
            .get(device.user_id)?
            .ok_or(EngineError::Unauthenticated)?;
        if user.policy.is_disabled {
            return Err(EngineError::Unauthenticated);
        }
        Ok(Session { user, device })
    }

    pub fn logout(&self, s: &Session) -> Result<()> {
        match self.r().devices.delete(s.device.id) {
            Ok(()) => {}
            // An API key is not a sign-in: logout with one is a no-op (the key stays valid,
            // it is revoked by its administrator). `authenticate_key` lends the key's id and
            // hash to the session's device, so the device table has no such row.
            Err(EngineError::NotFound) if self.is_api_key_session(s) => return Ok(()),
            Err(e) => return Err(e),
        }
        self.forget_devices(&[s.device.id]);
        self.inner.qc.forget_device(&s.device.device_id);
        self.kill_device_transcodes(s.user.id, s.device.id);
        Ok(())
    }

    fn is_api_key_session(&self, s: &Session) -> bool {
        matches!(
            self.r().api_keys.by_hash(&s.device.token_hash),
            Ok(Some(k)) if k.id == s.device.id
        )
    }

    /// False once the device (or API key) behind this session was revoked. Checked after a
    /// socket or play session is registered, closing the window between sign-in and revoke.
    pub fn session_alive(&self, s: &Session) -> bool {
        let hash = &s.device.token_hash;
        let device = matches!(
            self.r().devices.by_token_hash(hash),
            Ok(Some(d)) if d.id == s.device.id
        );
        device || matches!(self.r().api_keys.by_hash(hash), Ok(Some(k)) if k.id == s.device.id)
    }

    /// Registers a live socket for the session; refused over the limits or when the session was
    /// revoked in the meantime (SEC-10).
    pub fn register_socket(
        &self,
        s: &Session,
    ) -> std::result::Result<engine_hub::Slot, engine_hub::Refused> {
        let slot = self.inner.hub.register(s.user.id, s.device.id)?;
        if self.session_alive(s) {
            Ok(slot)
        } else {
            Err(engine_hub::Refused::Revoked)
        }
    }

    /// `GET /Users/Public`: LOCAL only, otherwise empty.
    pub fn public_users(&self, local: bool) -> Result<Vec<User>> {
        if !local {
            return Ok(Vec::new());
        }
        let unclaimed = self.unclaimed_users();
        Ok(self
            .r()
            .users
            .list()?
            .into_iter()
            .filter(|u| !u.policy.is_hidden && !u.policy.is_disabled && !unclaimed.contains(&u.id))
            .collect())
    }

    /// [`Core::public_users`] for a peer that may be at home; where nobody can tell, it stays empty.
    pub fn public_users_from(&self, place: crate::Place) -> Result<Vec<User>> {
        let users = self.public_users(place.is_local())?;
        if let Some(way) = place.doubt()
            && !users.is_empty()
        {
            self.note_missed(way)?;
            return Ok(Vec::new());
        }
        Ok(users)
    }

    /// Somebody missed a rule for home because of an address that says nothing. It matters while there is
    /// an account without a password: with one, everybody gets in from everywhere.
    fn note_missed(&self, way: engine_auth::Way) -> Result<()> {
        if self.r().users.list()?.iter().any(User::open_at_home) {
            self.inner.neighbours.doubt().missed(way, self.now());
        }
        Ok(())
    }

    /// A user by id. Another user's record needs an administrator (SEC-52); others get 403.
    pub fn user(&self, s: &Session, id: Id) -> Result<User> {
        if id != s.user.id && !s.is_admin() {
            return Err(EngineError::Forbidden);
        }
        self.r().users.get(id)?.ok_or(EngineError::NotFound)
    }

    /// The libraries the user is shown (`/UserViews`).
    pub fn views(&self, s: &Session) -> Result<Vec<Library>> {
        let mut libs = self.allowed_libraries(s)?;
        libs.retain(|l| !self.hides(l.kind));
        Ok(libs)
    }

    /// Every library the user has a right to, also those the server shows to nobody: for the
    /// administrator's lists and for scans.
    pub fn allowed_libraries(&self, s: &Session) -> Result<Vec<Library>> {
        Ok(self
            .r()
            .libraries
            .list()?
            .into_iter()
            .filter(|l| s.user.policy.can_see_library(l.id))
            .collect())
    }

    /// Whether libraries of this kind are shown to nobody.
    fn hides(&self, kind: LibraryKind) -> bool {
        self.inner.hide_books_and_photos && matches!(kind, LibraryKind::Books | LibraryKind::Photos)
    }

    /// The libraries shown to nobody. A library list that can not be read counts as none: the
    /// query that follows fails on the same database.
    pub(crate) fn hidden_libraries(&self) -> Vec<Id> {
        if !self.inner.hide_books_and_photos {
            return Vec::new();
        }
        let libs = self.r().libraries.list().unwrap_or_default();
        libs.iter()
            .filter(|l| self.hides(l.kind))
            .map(|l| l.id)
            .collect()
    }

    /// What lists show this person: their rights, minus the libraries shown to nobody. The
    /// library decides, not the kind of the title, so a clip in a photo library is out too.
    pub(crate) fn sight(&self, s: &Session) -> engine_domain::Visibility {
        engine_domain::Visibility {
            hidden_libraries: self.hidden_libraries(),
            ..s.user.policy.visibility()
        }
    }

    /// Whether the server has any music library with the music switch on, whoever may use it.
    pub fn music_served(&self) -> Result<bool> {
        Ok(self
            .r()
            .libraries
            .list()?
            .iter()
            .any(|l| l.kind == LibraryKind::Music && l.music_enabled))
    }

    // ---- Quick Connect ----

    pub fn quick_connect_enabled(&self) -> bool {
        self.inner.config.quick_connect_enabled
    }

    /// `local` picks the limit: 60/min per LAN address, 20/min per remote address (a flood guard; the real cap is the
    /// 10 open codes per address in the store).
    pub fn qc_initiate(
        &self,
        ip: &str,
        local: bool,
        client: &ClientAuth,
    ) -> Result<engine_auth::QcPending> {
        let now = self.now();
        self.quick_connect_gate()?;
        let limit = if local {
            &self.inner.qc_init_limit
        } else {
            &self.inner.qc_init_remote
        };
        // A reload of the login page only swaps this device's own code: no new entry, so no hit
        // on the limiter (a fresh device or a flood of new ones still meets it).
        if !self.inner.qc.would_replace(ip, client, now) {
            limit.check(ip, self.steady_now()).map_err(busy)?;
        }
        self.inner.qc.initiate(ip, client, now).map_err(qc_err)
    }

    /// `GET /QuickConnect/Connect?secret`: `(code, authenticated, requester)`. Own limit, not the
    /// login limiter (SEC-78/79): 30/min per secret hash and 120/min per IP.
    pub fn qc_poll(&self, ip: &str, secret: &str) -> Result<(String, bool, ClientAuth)> {
        let now = self.now();
        self.quick_connect_gate()?;
        self.inner
            .qc_poll_ip
            .check(ip, self.steady_now())
            .map_err(busy)?;
        let known = self.inner.qc.status(secret, now);
        if known.is_ok() {
            self.inner
                .qc_poll_secret
                .check(&engine_auth::hash_token(secret), self.steady_now())
                .map_err(busy)?;
        }
        known.map_err(|e| match e {
            QcError::Unknown | QcError::Expired => EngineError::NotFound,
            other => qc_err(other),
        })
    }

    /// Whether the code behind `secret` is approved yet, without a rate-limit hit: the v1 long poll
    /// calls it in a loop after one limited `qc_poll`. Unknown or expired is `NotFound`.
    pub fn qc_peek(&self, secret: &str) -> Result<bool> {
        self.quick_connect_gate()?;
        self.inner
            .qc
            .status(secret, self.now())
            .map(|(_, approved, _)| approved)
            .map_err(|_| EngineError::NotFound)
    }

    /// The requester behind a code, for the approving device: `(client, approved, expires_at_ms)`.
    pub fn qc_info(&self, s: &Session, code: &str) -> Result<(ClientAuth, bool, i64)> {
        let now = self.now();
        self.quick_connect_gate()?;
        if s.device.pin_login {
            return Err(EngineError::Forbidden);
        }
        self.inner
            .login_limit
            .check(&format!("qc-approve:{}", s.user.id), self.steady_now())
            .map_err(busy)?;
        self.inner
            .qc
            .info(code, now)
            .map_err(|_| EngineError::NotFound)
    }

    /// A signed-in user refuses the code shown on the other device.
    pub fn qc_deny(&self, s: &Session, code: &str) -> Result<()> {
        let now = self.now();
        self.quick_connect_gate()?;
        if s.device.pin_login {
            return Err(EngineError::Forbidden);
        }
        self.inner
            .login_limit
            .check(&format!("qc-approve:{}", s.user.id), self.steady_now())
            .map_err(busy)?;
        self.inner
            .qc
            .deny(code, now)
            .map_err(|_| EngineError::NotFound)
    }

    /// A signed-in user approves the code shown on the other device. A wrong, dead or used code is
    /// `NotFound`: apps read `Unauthenticated` as the end of the caller's own sign-in.
    pub fn qc_authorize(&self, s: &Session, code: &str) -> Result<()> {
        let now = self.now();
        self.quick_connect_gate()?;
        // A PIN session can never approve a new device (SEC-15).
        if s.device.pin_login {
            return Err(EngineError::Forbidden);
        }
        self.inner
            .login_limit
            .check(&format!("qc-approve:{}", s.user.id), self.steady_now())
            .map_err(busy)?;
        self.inner
            .qc
            .authorize(code, s.user.id, now)
            .map(|_| ())
            .map_err(|e| match e {
                QcError::Unknown | QcError::Expired => EngineError::NotFound,
                other => qc_err(other),
            })
    }

    /// `POST /Users/AuthenticateWithQuickConnect`: the one collection.
    pub fn qc_login(
        &self,
        ip: &str,
        place: impl Into<crate::Place>,
        secret: &str,
        client: &ClientAuth,
    ) -> Result<LoginOk> {
        let now = self.now();
        self.quick_connect_gate()?;
        self.inner
            .login_limit
            .check(ip, self.steady_now())
            .map_err(busy)?;
        let (user_id, requester) = self.inner.qc.take(secret, now).map_err(qc_err)?;
        let user = self
            .r()
            .users
            .get(user_id)?
            .ok_or(EngineError::Unauthenticated)?;
        if user.policy.is_disabled {
            return Err(EngineError::Unauthenticated);
        }
        let place = place.into();
        if !place.is_local()
            && self.account_locked(user.id, self.steady_now())
            && self.known_from(user.id, &client.device_id, ip, now)?
                == engine_domain::Known::default()
        {
            return Err(EngineError::Unauthenticated);
        }
        let mut c = client.clone();
        if c.client.is_empty() {
            c = requester;
        }
        self.check_sign_in(&user, &c.device_id, place, now)?;
        self.r().users.record_login(user.id, true, now)?;
        self.issue(user, &c, ip, now, false)
    }

    pub(crate) fn quick_connect_gate(&self) -> Result<()> {
        if self.inner.config.quick_connect_enabled {
            Ok(())
        } else {
            Err(EngineError::Forbidden)
        }
    }
}

/// Whether the account still opens the way it did when `was` was read. A hash of an old kind is written
/// anew by the first right password, that alone changes nothing.
fn same_door(was: &User, is: &User) -> bool {
    !is.policy.is_disabled
        && was.password_missing() == is.password_missing()
        && (was.password_hash == is.password_hash
            || (is.password_hash.is_some()
                && was.password_hash.as_deref().is_some_and(needs_rehash)))
}

fn qc_err(e: QcError) -> EngineError {
    match e {
        QcError::Busy => busy(60_000),
        QcError::Unknown | QcError::Expired => EngineError::Unauthenticated,
        QcError::NotApproved => EngineError::Unauthenticated,
    }
}

#[cfg(test)]
mod fail_map_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use engine_domain::Id;
    use engine_testkit::FakeRepos;

    fn core() -> Core {
        Core::new(
            crate::Repos::from_one(FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
    }

    #[test]
    fn a_full_failed_login_map_keeps_active_lockouts() {
        let c = core();
        let victim = Id::from_bytes([1; 16]);
        let now = 1_000_000;
        for _ in 0..LOCK_AFTER {
            c.note_failure(victim, "203.0.113.5", now);
        }
        assert!(c.is_locked(victim, "203.0.113.5", now + 1));
        // A flood of other (user, ip) pairs fills the map several times over.
        for i in 0..(MAX_FAIL_ENTRIES * 3) {
            let other = Id::from_bytes([2; 16]);
            c.note_failure(other, &format!("ip{i}"), now + 2 + i as i64);
        }
        assert!(c.fails().len() <= MAX_FAIL_ENTRIES);
        assert!(
            c.is_locked(victim, "203.0.113.5", now + 10),
            "the lockout survives the flood"
        );
    }
}

#[cfg(test)]
mod lockout_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use engine_domain::{NewUser, Policy};
    use engine_testkit::FakeRepos;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    const PW: &str = "correct horse battery";

    fn world() -> (Core, Arc<AtomicI64>, User, User) {
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let c2 = Arc::clone(&clock);
        let core = Core::with_clock(
            crate::Repos::from_one(FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
            Box::new(move || c2.load(Ordering::SeqCst)),
        );
        let mk = |name: &str, admin: bool| {
            let policy = Policy {
                is_administrator: admin,
                login_attempts_before_lockout: 3,
                ..Policy::default()
            };
            core.r()
                .users
                .create(NewUser {
                    name: name.into(),
                    password_hash: Some(hash_password(PW).unwrap()),
                    policy,
                    now: 1,
                })
                .unwrap()
        };
        let admin = mk("owner", true);
        let alice = mk("alice", false);
        (core, clock, admin, alice)
    }

    fn req(name: &str, pw: &str, ip: &str) -> LoginRequest {
        LoginRequest {
            username: name.into(),
            password: Some(RedactedString::new(pw)),
            client: ClientAuth {
                client: "t".into(),
                device: "d".into(),
                device_id: format!("dev-{ip}"),
                version: "1".into(),
                token: None,
            },
            ip: ip.into(),
            local: false,
        }
    }

    fn rejected(r: Result<LoginOk>) -> bool {
        matches!(r, Err(EngineError::Unauthenticated))
    }

    #[test]
    fn lockout_five_wrong_from_one_address_then_right_password_stays_locked_until_time_passes() {
        let (c, clock, _admin, _alice) = world();
        // Another person's wrong guesses arrive from the same address: 5 tries (login limit is 10/min).
        for _ in 0..5 {
            assert!(rejected(c.login(req("alice", "nope", "203.0.113.9"))));
        }
        // The account lock (3 tries) is on too; the address lock holds as well.
        assert!(rejected(c.login(req("alice", PW, "203.0.113.9"))));
        clock.fetch_add(14 * 60_000, Ordering::SeqCst);
        assert!(rejected(c.login(req("alice", PW, "203.0.113.9"))));
        clock.fetch_add(2 * 60_000, Ordering::SeqCst);
        assert!(c.login(req("alice", PW, "203.0.113.9")).is_ok());
    }

    const JUMPS: [i64; 2] = [3650 * 86_400_000, -3650 * 86_400_000];

    /// A world whose wall clock can jump while the time that passes is another clock.
    fn two_clocks() -> (Core, Arc<AtomicI64>, Arc<AtomicI64>) {
        let (c, wall, ..) = world();
        wall.store(1_800_000_000_000, Ordering::SeqCst);
        let steady = Arc::new(AtomicI64::new(1_000));
        let s2 = Arc::clone(&steady);
        let c = c.with_steady_clock(Box::new(move || s2.load(Ordering::SeqCst)));
        (c, wall, steady)
    }

    #[test]
    fn lockout_neither_ends_nor_stays_because_the_clock_jumped() {
        for jump in JUMPS {
            let (c, wall, steady) = two_clocks();
            for _ in 0..5 {
                assert!(rejected(c.login(req("alice", "nope", "203.0.113.9"))));
            }
            wall.fetch_add(jump, Ordering::SeqCst);
            assert!(rejected(c.login(req("alice", PW, "203.0.113.9"))));
            steady.fetch_add(14 * 60_000, Ordering::SeqCst);
            assert!(rejected(c.login(req("alice", PW, "203.0.113.9"))));
            steady.fetch_add(2 * 60_000, Ordering::SeqCst);
            assert!(
                c.login(req("alice", PW, "203.0.113.9")).is_ok(),
                "jump {jump}"
            );
        }
    }

    #[test]
    fn the_sign_in_limit_neither_ends_nor_stays_because_the_clock_jumped() {
        for jump in JUMPS {
            let (c, wall, steady) = two_clocks();
            let guess = || {
                let r = c.login(req("nobody", "nope", "203.0.113.9"));
                matches!(r, Err(EngineError::Busy { .. }))
            };
            for _ in 0..10 {
                assert!(!guess());
            }
            assert!(guess());
            wall.fetch_add(jump, Ordering::SeqCst);
            assert!(guess(), "jump {jump}");
            steady.fetch_add(61_000, Ordering::SeqCst);
            assert!(!guess(), "jump {jump}");
        }
    }

    #[test]
    fn lockout_one_address_does_not_lock_the_account_for_others() {
        let (c, _clock, _admin, alice) = world();
        // Alice has no account-wide limit here: only her (account, address) pair locks.
        let mut p = alice.policy.clone();
        p.login_attempts_before_lockout = -1;
        c.r().users.set_policy(alice.id, p).unwrap();
        for _ in 0..5 {
            assert!(rejected(c.login(req("alice", "nope", "203.0.113.9"))));
        }
        assert!(rejected(c.login(req("alice", PW, "203.0.113.9"))));
        assert!(c.login(req("alice", PW, "198.51.100.4")).is_ok());
    }

    #[test]
    fn lockout_an_administrator_is_never_locked_on_the_whole_account() {
        let (c, _clock, admin, _alice) = world();
        for i in 0..10 {
            // Ten wrong passwords from ten addresses: the address locks never reach 5 each.
            assert!(rejected(c.login(req(
                "owner",
                "nope",
                &format!("203.0.113.{i}")
            ))));
        }
        assert!(!c.account_locked(admin.id, c.now()));
        assert!(c.login(req("owner", PW, "198.51.100.77")).is_ok());
        // One address that guesses locks only itself (the address limit is 10 tries a minute).
        for _ in 0..6 {
            let _ = c.login(req("owner", "nope", "203.0.113.200"));
        }
        assert!(rejected(c.login(req("owner", PW, "203.0.113.200"))));
        assert!(c.login(req("owner", PW, "198.51.100.78")).is_ok());
    }

    #[test]
    fn lockout_account_lock_for_a_normal_user_and_admin_unlock() {
        let (c, _clock, admin, alice) = world();
        for i in 0..3 {
            assert!(rejected(c.login(req(
                "alice",
                "nope",
                &format!("203.0.113.{i}")
            ))));
        }
        assert!(c.account_locked(alice.id, c.now()));
        assert!(rejected(c.login(req("alice", PW, "198.51.100.4"))));
        let s = Session {
            user: admin.clone(),
            device: Device {
                id: Id::from_bytes([9; 16]),
                user_id: admin.id,
                device_id: "a".into(),
                name: "a".into(),
                app: "a".into(),
                app_version: String::new(),
                token_hash: String::new(),
                created_at: 0,
                last_seen_at: 0,
                last_ip: None,
                pin_login: false,
            },
        };
        let locks = c.admin_locks(&s).unwrap();
        assert!(locks.get(&alice.id).is_some_and(|u| *u > c.now()));
        c.admin_unlock_user(&s, alice.id).unwrap();
        assert!(c.admin_locks(&s).unwrap().is_empty());
        assert!(c.login(req("alice", PW, "198.51.100.4")).is_ok());
        // Only an administrator may unlock.
        let s2 = Session {
            user: alice.clone(),
            device: s.device.clone(),
        };
        assert!(c.admin_unlock_user(&s2, alice.id).is_err());
        assert_eq!(
            c.admin_unlock_user(&s, Id::from_bytes([5; 16])),
            Err(EngineError::NotFound)
        );
    }

    #[test]
    fn lockout_unknown_name_never_says_locked() {
        let (c, _clock, _admin, _alice) = world();
        // Nine tries stay below the 10/min address limit; every answer is the plain 401.
        for _ in 0..9 {
            assert!(rejected(c.login(req("ghost", "nope", "203.0.113.50"))));
        }
        // The same plain 401 as for a locked real account: nothing tells them apart.
        assert!(rejected(c.login(req("ghost", PW, "203.0.113.51"))));
    }
}

#[cfg(test)]
mod api_key_shape_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use engine_domain::{NewUser, Policy};
    use engine_testkit::FakeRepos;

    const PW: &str = "correct horse battery";

    fn core() -> Core {
        Core::new(
            crate::Repos::from_one(FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
    }

    fn user(core: &Core, policy: Policy) -> User {
        core.r()
            .users
            .create(NewUser {
                name: "alice".into(),
                password_hash: Some(hash_password(PW).unwrap()),
                policy,
                now: 1,
            })
            .unwrap()
    }

    fn req(device_id: &str, local: bool) -> LoginRequest {
        LoginRequest {
            username: "alice".into(),
            password: Some(RedactedString::new(PW)),
            client: ClientAuth {
                client: "t".into(),
                device: "d".into(),
                device_id: device_id.into(),
                version: "1".into(),
                token: None,
            },
            ip: "203.0.113.9".into(),
            local,
        }
    }

    fn device(user: &User, device_id: &str) -> Device {
        Device {
            id: Id::from_bytes([3; 16]),
            user_id: user.id,
            device_id: device_id.into(),
            name: "d".into(),
            app: "t".into(),
            app_version: "1".into(),
            token_hash: "h".into(),
            created_at: 1,
            last_seen_at: 1,
            last_ip: None,
            pin_login: false,
        }
    }

    #[test]
    fn a_client_cannot_sign_in_with_a_device_id_shaped_like_an_api_key() {
        let c = core();
        user(&c, Policy::default());
        for bad in ["apikey-x", "APIKEY-00000000000000000000000000000000"] {
            assert!(
                matches!(c.login(req(bad, true)), Err(EngineError::Invalid { .. })),
                "{bad}"
            );
        }
        assert!(c.login(req("my-phone", true)).is_ok());
    }

    #[test]
    fn a_device_id_with_the_key_prefix_does_not_make_a_session_an_api_key() {
        let c = core();
        let u = user(
            &c,
            Policy {
                enable_remote_access: false,
                enable_all_devices: false,
                enable_live_tv_access: false,
                ..Policy::default()
            },
        );
        // A row whose device id merely starts with the prefix (another row's id, any text).
        let s = Session {
            user: u.clone(),
            device: device(&u, &format!("apikey-{}", Id::from_bytes([9; 16]))),
        };
        assert!(!s.is_api_key());
        assert!(
            c.authorize_request(&s, false).is_err(),
            "remote access stays off"
        );
        assert!(
            c.authorize_request(&s, true).is_err(),
            "the device list still applies"
        );
        assert!(c.authorize_live_tv(&s).is_err());
        // The row an API key lends names its own id: that one is a key.
        let d = device(&u, &format!("apikey-{}", Id::from_bytes([3; 16])));
        let key = Session { user: u, device: d };
        assert!(key.is_api_key());
        assert!(c.authorize_request(&key, false).is_ok());
    }
}

#[cfg(test)]
mod pin_admin_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use engine_domain::{NewUser, Policy};
    use engine_testkit::FakeRepos;

    fn core() -> Core {
        Core::new(
            crate::Repos::from_one(FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
    }

    fn user(core: &Core, name: &str, admin: bool) -> User {
        core.r()
            .users
            .create(NewUser {
                name: name.into(),
                password_hash: Some(hash_password("correct horse battery").unwrap()),
                policy: Policy {
                    is_administrator: admin,
                    ..Policy::default()
                },
                now: 1,
            })
            .unwrap()
    }

    fn sign_in(core: &Core, user: &User, device_id: &str, pin: bool) -> Session {
        let client = ClientAuth {
            client: "t".into(),
            device: "d".into(),
            device_id: device_id.into(),
            version: "1".into(),
            token: None,
        };
        let ok = core
            .issue(user.clone(), &client, "10.0.0.2", core.now(), pin)
            .unwrap();
        Session {
            user: ok.user,
            device: ok.device,
        }
    }

    /// Checking a password takes a while: an account that closes meanwhile, or gets another password, does
    /// not keep the sign-in that was under way.
    #[test]
    fn a_sign_in_under_way_does_not_survive_a_closed_account_or_a_new_password() {
        let c = core();
        let client = ClientAuth {
            client: "t".into(),
            device: "d".into(),
            device_id: "phone".into(),
            version: "1".into(),
            token: None,
        };
        let try_it = |was: &User| c.issue(was.clone(), &client, "10.0.0.2", c.now(), false);
        let users = &c.r().users;
        let ida = user(&c, "ida", false);
        users.set_password_hash(ida.id, None).unwrap();
        let open = users.get(ida.id).unwrap().unwrap();
        assert!(try_it(&open).is_ok());
        c.wait_for_link(&open).unwrap();
        assert!(matches!(try_it(&open), Err(EngineError::Unauthenticated)));
        assert!(c.r().devices.list_seen_since(0).unwrap().is_empty());

        let ben = user(&c, "ben", false);
        assert!(try_it(&ben).is_ok());
        let new = hash_password("another battery staple").unwrap();
        users.set_password_hash(ben.id, Some(new)).unwrap();
        assert!(matches!(try_it(&ben), Err(EngineError::Unauthenticated)));
        // An old kind of hash was written anew by the sign-in beside this one.
        let old = User {
            password_hash: Some("$PBKDF2-SHA512$iterations=210000$00$00".into()),
            ..users.get(ben.id).unwrap().unwrap()
        };
        assert!(try_it(&old).is_ok());
    }

    /// A PIN sign-in of an administrator account acts as a plain user everywhere (SEC-15):
    /// other people's records, devices and sessions stay out of reach.
    #[test]
    fn a_pin_session_of_an_administrator_is_never_an_administrator() {
        let c = core();
        let owner = user(&c, "owner", true);
        let alice = user(&c, "alice", false);
        let alice_s = sign_in(&c, &alice, "alice-tv", false);
        let pin = sign_in(&c, &owner, "owner-pin", true);
        let pw = sign_in(&c, &owner, "owner-pw", false);
        assert!(!pin.is_admin() && pw.is_admin());

        assert!(matches!(
            c.user(&pin, alice.id),
            Err(EngineError::Forbidden)
        ));
        assert!(c.user(&pin, owner.id).is_ok());
        assert!(c.user(&pw, alice.id).is_ok());

        assert!(matches!(
            c.remote_target(&pin, alice_s.device.id),
            Err(EngineError::NotFound)
        ));
        assert!(c.remote_target(&pw, alice_s.device.id).is_ok());

        let mine: Vec<Id> = c
            .sessions(&pin, None)
            .unwrap()
            .into_iter()
            .map(|v| v.device.id)
            .collect();
        assert!(mine.contains(&pin.device.id) && !mine.contains(&alice_s.device.id));
        assert_eq!(c.sessions(&pw, None).unwrap().len(), 3);
    }
}

#[cfg(test)]
mod dead_session_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use engine_domain::{NewUser, Policy};
    use engine_testkit::FakeRepos;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn world() -> (Core, Arc<AtomicI64>, User) {
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let c2 = Arc::clone(&clock);
        let core = Core::with_clock(
            crate::Repos::from_one(FakeRepos::new()),
            crate::CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
            Box::new(move || c2.load(Ordering::SeqCst)),
        );
        let user = core
            .r()
            .users
            .create(NewUser {
                name: "mara".into(),
                password_hash: Some(hash_password("correct horse battery").unwrap()),
                policy: Policy::default(),
                now: 1,
            })
            .unwrap();
        (core, clock, user)
    }

    fn sign_in(core: &Core, user: &User, device_id: &str, name: &str) -> Session {
        let client = ClientAuth {
            client: "Swiftly Player".into(),
            device: name.into(),
            device_id: device_id.into(),
            version: "1".into(),
            token: None,
        };
        let ok = core
            .issue(user.clone(), &client, "10.0.0.2", core.now(), false)
            .unwrap();
        Session {
            user: ok.user,
            device: ok.device,
        }
    }

    fn listed(core: &Core, s: &Session) -> Vec<Id> {
        core.sessions(s, None)
            .unwrap()
            .into_iter()
            .map(|v| v.device.id)
            .collect()
    }

    #[test]
    fn an_idle_session_without_a_socket_is_not_listed_but_a_connected_one_stays() {
        let (c, clock, user) = world();
        let quiet = sign_in(&c, &user, "quiet", "iPhone");
        let tv = sign_in(&c, &user, "tv", "Wohnzimmer-TV");
        let _socket = c.register_socket(&tv).unwrap();
        clock.fetch_add(4 * 60_000, Ordering::SeqCst);
        let me = sign_in(&c, &user, "me", "iPad");
        assert!(listed(&c, &me).contains(&quiet.device.id), "still fresh");
        clock.fetch_add(2 * 60_000, Ordering::SeqCst);
        let now = listed(&c, &me);
        assert!(!now.contains(&quiet.device.id), "idle and offline: gone");
        assert!(now.contains(&tv.device.id), "connected stays however idle");
        assert!(now.contains(&me.device.id));
    }
}
