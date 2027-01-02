//! The first sign-in of somebody who came over the address of their old server. It gives no passwords away, so it is asked
//! once whether this one is right; then the password is kept here and the old server is never asked about them again.

use std::sync::atomic::{AtomicUsize, Ordering};

use engine_domain::model::{ASKS_OLD_SERVER, MOVED};
use engine_domain::{EngineError, Id, Result, User};

use crate::{Core, LoginRequest};

/// The server people came from, while it still answers.
pub trait OldServer: Send + Sync {
    /// Whose name and password these are there. `None`: wrong, or nobody answers.
    fn who(&self, name: &str, password: &str) -> Option<Id>;
}

/// So many sign-ins wait for the old server at once; it may be slow or gone.
const AT_ONCE: usize = 4;
static ASKING: AtomicUsize = AtomicUsize::new(0);

struct Turn;
impl Turn {
    fn take() -> Option<Turn> {
        let turn = Turn;
        // Given back by `drop`, also when there was none left.
        (ASKING.fetch_add(1, Ordering::AcqRel) < AT_ONCE).then_some(turn)
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        ASKING.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Core {
    /// The person with their password from the old server, which is theirs here from now on. `None`: this is not for them,
    /// or the old server says no.
    pub(crate) fn password_from_before(
        &self,
        user: &User,
        req: &LoginRequest,
        password: &str,
    ) -> Result<Option<User>> {
        let Some(old) = &self.inner.old_server else {
            return Ok(None);
        };
        if user.password_hash.is_some()
            || user.auth_provider != MOVED
            || password.is_empty()
            || req.client.device_id == ASKS_OLD_SERVER
        {
            return Ok(None);
        }
        let Some(_turn) = Turn::take() else {
            return Err(EngineError::Busy {
                retry_after: std::time::Duration::from_secs(5),
            });
        };
        // The name alone is not enough: the account there has to be the one that came over.
        let Some(there) = old.who(&req.username, password) else {
            return Ok(None);
        };
        if !self.r().users.aliases(user.id)?.contains(&there) {
            return Ok(None);
        }
        // Asking took a while: whoever got a password meanwhile keeps that one, perhaps this very one from another device.
        let Some(now) = self.r().users.get(user.id)? else {
            return Ok(None);
        };
        if let Some(h) = &now.password_hash {
            let same = engine_auth::try_verify_password(h, password)?;
            return Ok(same.then_some(now));
        }
        if now.auth_provider != MOVED {
            return Ok(None);
        }
        let hash = engine_auth::hash_password(password)?;
        self.r()
            .users
            .set_password_hash(user.id, Some(hash.clone()))?;
        self.vault_remember(user.id, password, &hash);
        self.password_chosen(user.id)?;
        // A link that is still around would let somebody else choose another one.
        if let Some(invites) = &self.inner.invites {
            invites.close_invites(user.id, self.now())?;
        }
        self.r().users.get(user.id)
    }
}
