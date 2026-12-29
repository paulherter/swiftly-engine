//! Invite links (IMP-4): one person, one single-use link, seven days. The link's secret is never
//! stored, only its hash.

use crate::{Id, Result};

/// How long an invite works (Unix ms).
pub const INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub id: Id,
    pub user_id: Id,
    pub token_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    /// `Some` once the person has used the link.
    pub claimed_at: Option<i64>,
}

pub trait InviteRepo: Send + Sync {
    /// Stores the invite and removes older UNCLAIMED invites of the same person (one live link each).
    fn create_invite(&self, invite: Invite) -> Result<()>;
    fn invite_by_hash(&self, token_hash: &str) -> Result<Option<Invite>>;
    /// Marks the invite used. True only for the call that did it: a second call, or one at or
    /// after `expires_at`, changes nothing and returns false.
    fn claim_invite(&self, id: Id, now: i64) -> Result<bool>;
    /// The person got a password another way: their open links count as used from now on.
    fn close_invites(&self, user: Id, now: i64) -> Result<()>;
    /// Whether the person has a link that still works.
    fn has_open_invite(&self, user: Id, now: i64) -> Result<bool>;
    /// People who have at least one invite and have never claimed one: kept out of user pickers.
    fn unclaimed_users(&self) -> Result<Vec<Id>>;
}
