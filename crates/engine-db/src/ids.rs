//! Id generation. Items and files get random UUID v7 ids once; an id is never computed from keys.

use engine_domain::Id;

/// A fresh time-ordered random id.
pub fn new_id() -> Id {
    Id::from_bytes(*uuid::Uuid::now_v7().as_bytes())
}

/// Eight random bytes for `sync_state.generation`.
pub(crate) fn new_generation() -> [u8; 8] {
    let u = uuid::Uuid::new_v4();
    let mut out = [0u8; 8];
    out.copy_from_slice(&u.as_bytes()[..8]);
    out
}
