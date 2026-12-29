//! Invite links (IMP-4, R3 1.5): an imported person has no password, so the admin hands out a
//! single-use link that is good for seven days. Only the hash of the secret is stored. No clock of
//! its own: callers pass `now` (Unix ms).

use engine_domain::{INVITE_TTL_MS, Invite, InviteRepo, Result};

use crate::token::{fresh_id, generate_secret, hash_token};

/// What a link stands for right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteState {
    /// No such link (or a guess): answered like any unknown address.
    Unknown,
    /// Used already or past its seven days: HTTP 410.
    Gone,
    Open(Invite),
}

/// Makes a fresh link for `user` (older unused links of that person stop working). Returns the
/// secret, which exists only in this return value, and the stored row.
pub fn issue(repo: &dyn InviteRepo, user: engine_domain::Id, now: i64) -> Result<(String, Invite)> {
    let secret = generate_secret();
    let token = secret.expose().to_owned();
    let invite = Invite {
        id: fresh_id(),
        user_id: user,
        token_hash: hash_token(&token),
        created_at: now,
        expires_at: now + INVITE_TTL_MS,
        claimed_at: None,
    };
    repo.create_invite(invite.clone())?;
    Ok((token, invite))
}

pub fn lookup(repo: &dyn InviteRepo, token: &str, now: i64) -> Result<InviteState> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(InviteState::Unknown);
    }
    Ok(
        match repo.invite_by_hash(&hash_token(&token.to_ascii_lowercase()))? {
            None => InviteState::Unknown,
            Some(i) if i.claimed_at.is_some() || i.expires_at <= now => InviteState::Gone,
            Some(i) => InviteState::Open(i),
        },
    )
}

/// Uses the link. The store decides atomically, so two parallel calls give one `Open`.
pub fn claim(repo: &dyn InviteRepo, token: &str, now: i64) -> Result<InviteState> {
    match lookup(repo, token, now)? {
        InviteState::Open(i) => Ok(if repo.claim_invite(i.id, now)? {
            InviteState::Open(i)
        } else {
            InviteState::Gone
        }),
        other => Ok(other),
    }
}

/// What the QR code carries: the Swiftly apps open it, a phone camera falls back to the web page.
pub fn qr_payload(token: &str) -> String {
    format!("swiftly://claim?token={token}")
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use engine_domain::{Id, InviteRepo, Result};

    use super::*;

    #[derive(Default)]
    struct MemInvites(Mutex<Vec<Invite>>);

    impl InviteRepo for MemInvites {
        fn create_invite(&self, invite: Invite) -> Result<()> {
            let mut v = self.0.lock().unwrap();
            v.retain(|i| !(i.user_id == invite.user_id && i.claimed_at.is_none()));
            v.push(invite);
            Ok(())
        }
        fn invite_by_hash(&self, token_hash: &str) -> Result<Option<Invite>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|i| i.token_hash == token_hash)
                .cloned())
        }
        fn claim_invite(&self, id: Id, now: i64) -> Result<bool> {
            let mut v = self.0.lock().unwrap();
            let Some(i) = v.iter_mut().find(|i| i.id == id) else {
                return Ok(false);
            };
            if i.claimed_at.is_some() || i.expires_at <= now {
                return Ok(false);
            }
            i.claimed_at = Some(now);
            Ok(true)
        }
        fn close_invites(&self, user: Id, now: i64) -> Result<()> {
            for i in self.0.lock().unwrap().iter_mut() {
                if i.user_id == user && i.claimed_at.is_none() {
                    i.claimed_at = Some(now);
                }
            }
            Ok(())
        }
        fn has_open_invite(&self, user: Id, now: i64) -> Result<bool> {
            let v = self.0.lock().unwrap();
            Ok(v.iter()
                .any(|i| i.user_id == user && i.claimed_at.is_none() && i.expires_at > now))
        }
        fn unclaimed_users(&self) -> Result<Vec<Id>> {
            Ok(Vec::new())
        }
    }

    const NOW: i64 = 1_700_000_000_000;
    const USER: Id = Id::from_bytes([3; 16]);

    #[test]
    fn the_secret_is_hex_and_only_its_hash_is_stored() {
        let repo = MemInvites::default();
        let (token, invite) = issue(&repo, USER, NOW).unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(invite.token_hash, hash_token(&token));
        assert_ne!(invite.token_hash, token);
        assert_eq!(invite.expires_at, NOW + INVITE_TTL_MS);
        assert_eq!(
            lookup(&repo, &token, NOW).unwrap(),
            InviteState::Open(invite.clone())
        );
        assert_eq!(
            lookup(&repo, &token.to_ascii_uppercase(), NOW).unwrap(),
            InviteState::Open(invite),
            "a link typed in capitals still works"
        );
    }

    #[test]
    fn guesses_of_the_wrong_shape_or_the_hash_are_unknown() {
        let repo = MemInvites::default();
        let (token, invite) = issue(&repo, USER, NOW).unwrap();
        for wrong in [
            "",
            &token[..63],
            &format!("{token}0"),
            &format!("{}g", &token[..63]),
            invite.token_hash.as_str(),
            &"0".repeat(64),
        ] {
            assert_eq!(
                lookup(&repo, wrong, NOW).unwrap(),
                InviteState::Unknown,
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn a_link_is_gone_at_its_expiry_and_after_one_claim() {
        let repo = MemInvites::default();
        let (token, _) = issue(&repo, USER, NOW).unwrap();
        assert!(matches!(
            lookup(&repo, &token, NOW + INVITE_TTL_MS - 1).unwrap(),
            InviteState::Open(_)
        ));
        assert_eq!(
            lookup(&repo, &token, NOW + INVITE_TTL_MS).unwrap(),
            InviteState::Gone
        );
        assert_eq!(
            claim(&repo, &token, NOW + INVITE_TTL_MS).unwrap(),
            InviteState::Gone
        );
        // in time: the first claim wins, the second finds a used link
        assert!(matches!(
            claim(&repo, &token, NOW + 1).unwrap(),
            InviteState::Open(_)
        ));
        assert_eq!(claim(&repo, &token, NOW + 2).unwrap(), InviteState::Gone);
        assert_eq!(lookup(&repo, &token, NOW + 2).unwrap(), InviteState::Gone);
    }

    #[test]
    fn a_new_link_replaces_the_unused_one_of_the_same_person() {
        let repo = MemInvites::default();
        let (old, _) = issue(&repo, USER, NOW).unwrap();
        let (new, _) = issue(&repo, USER, NOW + 1).unwrap();
        assert_eq!(lookup(&repo, &old, NOW + 1).unwrap(), InviteState::Unknown);
        assert!(matches!(
            lookup(&repo, &new, NOW + 1).unwrap(),
            InviteState::Open(_)
        ));
    }

    #[test]
    fn the_qr_payload_opens_the_app_with_the_token() {
        assert_eq!(qr_payload("abc"), "swiftly://claim?token=abc");
    }
}
