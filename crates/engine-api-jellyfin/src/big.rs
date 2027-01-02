//! Large bodies (pictures, song lists) are read into memory. The place for one is taken before the first byte is read: one
//! per person, and a few for everybody together. Who finds none is told when to try again.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use engine_domain::{EngineError, Id};

use crate::AppState;
use crate::error::ApiError;
use crate::extract::Authed;

/// People who may send something large at the same time.
const AT_ONCE: usize = 8;
const AGAIN: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Desk(Mutex<HashSet<Id>>);

static DESK: LazyLock<Desk> = LazyLock::new(Desk::default);

/// Given back when it is dropped: keep it until the work with the body is over.
pub struct Place {
    desk: &'static Desk,
    user: Id,
}

impl Desk {
    fn take(&'static self, user: Id) -> Result<Place, EngineError> {
        let mut taken = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if taken.len() >= AT_ONCE || !taken.insert(user) {
            return Err(EngineError::Busy { retry_after: AGAIN });
        }
        Ok(Place { desk: self, user })
    }
}

/// `Busy` when this person sends something large already, or too many others do.
pub fn place(user: Id) -> Result<Place, EngineError> {
    DESK.take(user)
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut taken = self.desk.0.lock().unwrap_or_else(|p| p.into_inner());
        taken.remove(&self.user);
    }
}

/// [`Authed`] with the place for a large body; it stands before the body in a handler.
pub struct AuthedBig(pub Authed, pub Place);

impl FromRequestParts<AppState> for AuthedBig {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, ApiError> {
        let a = Authed::from_request_parts(parts, st).await?;
        let place = place(a.session.user.id)?;
        Ok(AuthedBig(a, place))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_for_each_person_and_a_few_for_all() {
        let desk: &'static Desk = Box::leak(Box::default());
        let id = |n: usize| Id::from_bytes([n as u8; 16]);
        let mut held: Vec<_> = (0..AT_ONCE - 1).map(|n| desk.take(id(n))).collect();
        assert!(held.iter().all(Result::is_ok));
        assert!(matches!(desk.take(id(0)), Err(EngineError::Busy { .. })));
        let last = desk.take(id(100));
        assert!(last.is_ok(), "somebody else has room");
        assert!(desk.take(id(101)).is_err(), "all places are taken");
        drop(last);
        held.clear();
        assert!(desk.take(id(0)).is_ok());
    }
}
