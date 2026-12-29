//! Invite links (IMP-4): admin makes a link for an imported person, the person opens it and sets
//! a password. Never-claimed people are left out of the user pickers.

use std::sync::Arc;

use engine_auth::invite::{self, InviteState};
use engine_domain::{EngineError, Id, Invite, InviteRepo, Result, User};

use crate::Core;
use crate::session::Session;

/// Why a link does not work.
#[derive(Debug)]
pub enum InviteError {
    /// Used or past its seven days (HTTP 410).
    Gone,
    Engine(EngineError),
}

impl From<EngineError> for InviteError {
    fn from(e: EngineError) -> Self {
        InviteError::Engine(e)
    }
}

/// What an open link shows before the person sets a password.
#[derive(Debug, Clone)]
pub struct InviteInfo {
    pub user_name: String,
    pub expires_at: i64,
}

/// A link sets a password without knowing the old one, so it must never open an administrator
/// account that is in use. An imported administrator without a password still gets in by link.
fn guarded(u: &User) -> bool {
    u.policy.is_administrator && u.password_hash.is_some()
}

impl Core {
    /// The invite store. Call right after construction.
    pub fn with_invites(mut self, repo: Arc<dyn InviteRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.invites = Some(repo);
        }
        self
    }

    fn invite_repo(&self) -> Result<&Arc<dyn InviteRepo>> {
        self.inner.invites.as_ref().ok_or(EngineError::NotFound)
    }

    /// Admin: a new single-use link for `user`; returns the secret and the row.
    pub fn create_invite(&self, s: &Session, user: Id) -> Result<(String, Invite)> {
        self.require_admin(s)?;
        let target = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        if guarded(&target) {
            return Err(EngineError::invalid(
                "userIds",
                "an administrator who has a password gets no invite link",
            ));
        }
        let made = invite::issue(self.invite_repo()?.as_ref(), user, self.now())?;
        self.wait_for_link(&target)?;
        Ok(made)
    }

    /// Somebody without a password whose way in is a link: until it sets the password nobody is them, and
    /// whoever was in already is out. A password they have stays good until the link is used.
    pub(crate) fn wait_for_link(&self, user: &User) -> Result<()> {
        if user.password_hash.is_some() {
            return Ok(());
        }
        if !user.password_missing() {
            self.r()
                .users
                .set_auth_provider(user.id, engine_domain::model::INVITED)?;
        }
        self.vault_forget_apps(user.id)?;
        self.revoke_devices(user.id, None)?;
        self.end_other_streams(user.id, None);
        Ok(())
    }

    /// Anonymous: whom this link is for. Unknown = `NotFound`, used or expired = `Gone`.
    pub fn invite_info(&self, token: &str) -> std::result::Result<InviteInfo, InviteError> {
        match invite::lookup(self.invite_repo()?.as_ref(), token, self.now())? {
            InviteState::Unknown => Err(EngineError::NotFound.into()),
            InviteState::Gone => Err(InviteError::Gone),
            InviteState::Open(i) => self.info_of(&i),
        }
    }

    fn info_of(&self, i: &Invite) -> std::result::Result<InviteInfo, InviteError> {
        let u = self
            .r()
            .users
            .get(i.user_id)?
            .ok_or(EngineError::NotFound)?;
        if guarded(&u) {
            return Err(InviteError::Gone);
        }
        Ok(InviteInfo {
            user_name: u.name,
            expires_at: i.expires_at,
        })
    }

    /// Anonymous: uses the link and sets the person's first password. A bad password does not
    /// use the link up. Every device of that person is signed out, as after any new password.
    /// Returns the user's name.
    pub fn claim_invite(
        &self,
        token: &str,
        password: &str,
    ) -> std::result::Result<InviteInfo, InviteError> {
        let repo = self.invite_repo()?;
        let now = self.now();
        let open = match invite::lookup(repo.as_ref(), token, now)? {
            InviteState::Unknown => return Err(EngineError::NotFound.into()),
            InviteState::Gone => return Err(InviteError::Gone),
            InviteState::Open(i) => i,
        };
        let owner = self
            .r()
            .users
            .get(open.user_id)?
            .ok_or(EngineError::NotFound)?;
        // Made an administrator after the link went out.
        if guarded(&owner) {
            return Err(InviteError::Gone);
        }
        engine_auth::check_new_password(password)?;
        let hash = engine_auth::hash_password(password)?;
        match invite::claim(repo.as_ref(), token, now)? {
            InviteState::Open(i) => {
                self.r()
                    .users
                    .set_password_hash(i.user_id, Some(hash.clone()))?;
                self.vault_remember(i.user_id, password, &hash);
                self.vault_forget_apps(i.user_id)?;
                self.password_chosen(i.user_id)?;
                self.revoke_devices(i.user_id, None)?;
                Ok(InviteInfo {
                    user_name: owner.name,
                    expires_at: open.expires_at,
                })
            }
            _ => Err(InviteError::Gone),
        }
    }

    /// People who never claimed their invite (hidden from pickers).
    pub(crate) fn unclaimed_users(&self) -> Vec<Id> {
        self.inner
            .invites
            .as_ref()
            .and_then(|r| r.unclaimed_users().ok())
            .unwrap_or_default()
    }
}
