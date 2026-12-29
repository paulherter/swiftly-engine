//! Checks a password against the account's own hash. Login in `engine-core` asks it; limits, lockout
//! and the user's own sign-in rules stay around it.

use engine_domain::EngineError;

use crate::password::try_verify_password_or_dummy;

/// The local password hash. Same work for a missing hash (no timing hint, SEC-02).
pub struct LocalProvider {
    hash: Option<String>,
}

impl LocalProvider {
    pub fn new(hash: Option<&str>) -> Self {
        LocalProvider {
            hash: hash.map(str::to_owned),
        }
    }

    /// True when the password matches the stored hash.
    pub fn verify(&self, password: &str) -> Result<bool, EngineError> {
        try_verify_password_or_dummy(self.hash.as_deref(), password)
    }
}
