//! The sealed copy of a person's password that lets music apps sign in with a token
//! (`t = md5(password + salt)`, which needs the password itself). The store lives with the
//! OpenSubsonic adapter and the engine's master key; core only tells it when a password is set,
//! checked or gone. Never logged.

use std::sync::Arc;

use engine_domain::{EngineError, Id, Result};

use crate::{Core, Session};

pub trait PasswordVault: Send + Sync {
    /// A password was set or just checked: keeps a sealed copy (does nothing while the switch is off).
    /// `hash` is the password hash the password was verified against (or set as): the copy is
    /// valid only while that hash is still the person's current one.
    fn remember(&self, user: Id, password: &str, hash: &str);
    /// The person's copy is gone (password cleared, person deleted).
    fn forget(&self, user: Id);
    /// The app passwords the person made are gone too: a new password signs out every app.
    fn forget_apps(&self, user: Id) -> Result<()>;
    fn enabled(&self) -> bool;
    /// Off deletes every copy.
    fn set_enabled(&self, on: bool) -> Result<()>;
}

impl Core {
    /// The vault hears every password from now on (once; a second call is ignored).
    pub fn set_password_vault(&self, vault: Arc<dyn PasswordVault>) {
        let _ = self.inner.vault.set(vault);
    }

    pub(crate) fn vault_remember(&self, user: Id, password: &str, hash: &str) {
        if let Some(v) = self.inner.vault.get() {
            v.remember(user, password, hash);
        }
    }

    pub(crate) fn vault_forget(&self, user: Id) {
        if let Some(v) = self.inner.vault.get() {
            v.forget(user);
        }
    }

    pub(crate) fn vault_forget_apps(&self, user: Id) -> Result<()> {
        self.inner
            .vault
            .get()
            .map_or(Ok(()), |v| v.forget_apps(user))
    }

    /// Admin: whether music apps may sign in with the normal password (default on).
    pub fn music_apps_password(&self, s: &Session) -> Result<bool> {
        self.require_admin(s)?;
        Ok(self.inner.vault.get().is_some_and(|v| v.enabled()))
    }

    /// Admin: switches it; off deletes every sealed copy.
    pub fn set_music_apps_password(&self, s: &Session, on: bool) -> Result<()> {
        self.require_admin(s)?;
        self.audit(s, "music apps with the normal password", &on);
        self.inner
            .vault
            .get()
            .ok_or(EngineError::NotFound)?
            .set_enabled(on)
    }
}
