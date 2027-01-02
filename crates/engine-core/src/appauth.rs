//! Sessions for apps that send their credentials with every call and never hold a device token
//! (OpenSubsonic clients). The credential check itself lives in the adapter; this is the shared
//! part: the same sign-in walls as `Core::login` (rate limit per address and per account, the
//! 15-minute lock, the user's remote, schedule and device rules) and a session that is never
//! stored, like the one an API key gets.

use engine_auth::LocalProvider;
use engine_domain::{Device, EngineError, Id, Result, User};

use crate::{Core, Session};

/// Longest client name kept as the device id.
const MAX_CLIENT_CHARS: usize = 64;

fn busy(ms: i64) -> EngineError {
    EngineError::Busy {
        retry_after: std::time::Duration::from_millis(ms.max(1) as u64),
    }
}

impl Core {
    /// The user of that name, if any.
    pub fn app_user(&self, name: &str) -> Result<Option<User>> {
        self.r().users.by_name(name)
    }

    /// The user with that id, if any.
    pub fn app_user_by_id(&self, id: Id) -> Result<Option<User>> {
        self.r().users.get(id)
    }

    /// Whether the person of that name was signed in from this address before. Says nothing about a password.
    pub fn app_came_before(&self, name: &str, ip: &str) -> bool {
        let known = |u: User| self.known_from(u.id, "", ip, self.now());
        let user = self.app_user(name).ok().flatten();
        user.filter(|u| !u.policy.is_disabled)
            .is_some_and(|u| known(u).is_ok_and(|k| k.address))
    }

    /// Before a credential is checked: refuses an address or (remote only) an account with too
    /// many wrong tries, and a locked account with the plain `Unauthenticated`. It counts nothing:
    /// these apps sign in with every call and send dozens at once (a page of covers), so only what
    /// turned out wrong counts (`app_count_try`, `app_reject`). `app_accept` looks again: tries
    /// that run at the same time cannot find a right password past the limit.
    pub fn app_gate(&self, user: Option<&User>, name: &str, ip: &str, local: bool) -> Result<()> {
        let now = self.steady_now();
        self.inner.login_limit.open(ip, now).map_err(busy)?;
        if local {
            return Ok(());
        }
        if user.is_some_and(|u| self.is_locked(u.id, ip, now)) {
            return Err(EngineError::Unauthenticated);
        }
        let wall = self
            .inner
            .account_limit
            .open(&format!("acct:{}", name.trim().to_lowercase()), now)
            .map_err(busy)
            .and_then(|()| match user {
                Some(u) if self.account_locked(u.id, now) => Err(EngineError::Unauthenticated),
                _ => Ok(()),
            });
        // Those walls count the tries of everybody. An address this person came from before has its own.
        match (wall, user) {
            (Err(_), Some(u))
                if self.address_open(u.id, ip, now)
                    && self.known_from(u.id, "", ip, self.now())?.address =>
            {
                Ok(())
            }
            (wall, _) => wall,
        }
    }

    /// A try that was not right: counts against the address and (remote only) the account.
    pub fn app_count_try(&self, name: &str, ip: &str, local: bool) {
        let now = self.steady_now();
        let _ = self.inner.login_limit.check(ip, now);
        if !local {
            let _ = self
                .inner
                .account_limit
                .check(&format!("acct:{}", name.trim().to_lowercase()), now);
        }
    }

    /// The credential was wrong: a try, and a failure toward the locks (remote only).
    pub fn app_reject(&self, user: Option<&User>, name: &str, ip: &str, local: bool) {
        self.app_count_try(name, ip, local);
        if let (Some(u), false) = (user, local) {
            let now = self.steady_now();
            self.note_failure(u.id, ip, now);
            self.note_account_failure(u, now);
            self.note_address_failure(u, ip, now);
        }
    }

    /// The credential was right: looks at the walls once more, applies the user's own rules (remote
    /// access, schedule, device) and returns a session that is not stored. `client` is the app's
    /// own name (`c=`), kept as its device id.
    pub fn app_accept(
        &self,
        user: User,
        client: &str,
        ip: &str,
        place: impl Into<crate::Place>,
    ) -> Result<Session> {
        let place = place.into();
        if user.policy.is_disabled {
            return Err(EngineError::Unauthenticated);
        }
        self.app_gate(Some(&user), &user.name, ip, place.is_local())?;
        let now = self.now();
        let client: String = client.chars().take(MAX_CLIENT_CHARS).collect();
        let device_id = format!("opensubsonic-{client}");
        self.check_sign_in(&user, &device_id, place, now)?;
        self.clear_failures(user.id, ip);
        if place.is_local() || !self.account_locked(user.id, self.steady_now()) {
            self.clear_account_failures(user.id);
        }
        if !place.is_local() {
            self.r().devices.note_known(user.id, "", ip, now)?;
        }
        let mut seed = blake3::Hasher::new();
        seed.update(user.id.as_bytes());
        seed.update(device_id.as_bytes());
        let mut id = [0u8; 16];
        id.copy_from_slice(&seed.finalize().as_bytes()[..16]);
        let device = Device {
            id: Id::from_bytes(id),
            user_id: user.id,
            device_id,
            name: client.clone(),
            app: "OpenSubsonic".to_owned(),
            app_version: String::new(),
            token_hash: String::new(),
            created_at: now,
            last_seen_at: now,
            last_ip: Some(ip.to_owned()),
            pin_login: false,
        };
        Ok(Session { user, device })
    }

    /// A password that was checked before and still belongs to the current hash: keeps the sealed
    /// copy for token sign-ins (nothing is written when it is there already).
    pub fn app_password_known(&self, user: &User, password: &str) {
        if let Some(h) = user.password_hash.as_deref() {
            self.vault_remember(user.id, password, h);
        }
    }

    /// Whether `password` is the account's own password. Same work for an account without a
    /// password (no timing hint).
    pub fn app_check_password(&self, user: &User, password: &str) -> Result<bool> {
        let stored = user.password_hash.as_deref();
        let ok = LocalProvider::new(stored).verify(password)?;
        if ok && let Some(h) = stored {
            self.vault_remember(user.id, password, h);
        }
        Ok(ok)
    }
}
