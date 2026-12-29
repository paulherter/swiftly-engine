//! Where a request comes from, as far as the server can tell.

use engine_auth::Way;
use engine_domain::{EngineError, Result, User};

use crate::{Core, HOME_UNSURE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// At home beyond doubt.
    Home,
    /// Perhaps at home: the rules of home, but an account without a password stays closed.
    Unsure(Way),
    Away,
}

impl Place {
    pub fn new(local: bool, unsure: Option<Way>) -> Place {
        match (local, unsure) {
            (false, _) => Place::Away,
            (true, Some(way)) => Place::Unsure(way),
            (true, None) => Place::Home,
        }
    }

    /// Whether the rules of home hold.
    pub fn is_local(self) -> bool {
        self != Place::Away
    }

    /// Whether nobody can tell, and how the visitor came.
    pub fn doubt(self) -> Option<Way> {
        match self {
            Place::Unsure(way) => Some(way),
            _ => None,
        }
    }
}

impl From<bool> for Place {
    fn from(local: bool) -> Place {
        Place::new(local, None)
    }
}

impl Core {
    /// Whether `user` may use the server from `place`, whatever opened the door.
    pub(crate) fn may_be_at(&self, user: &User, place: Place) -> Result<()> {
        match place {
            Place::Away if !user.may_be_away() => Err(EngineError::Denied("Forbidden.")),
            Place::Unsure(way) if user.password_hash.is_none() => {
                if user.open_at_home() {
                    self.inner.neighbours.doubt().missed(way, self.now());
                }
                Err(EngineError::Denied(HOME_UNSURE))
            }
            _ => Ok(()),
        }
    }
}
