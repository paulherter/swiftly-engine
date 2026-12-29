//! Device tokens (SECURITY.md 2.2): 32 random bytes as 64 hex chars; the store only sees the
//! blake3 hash. A new login of the same `(user, device_id)` replaces the row (rotation).

use engine_domain::{Device, DeviceRepo, EngineError, Id, Result, User};
use swiftly_proto::auth::RedactedString;

use crate::header::ClientAuth;

/// Idle expiry of a token: 90 days.
pub const TOKEN_IDLE_MS: i64 = 90 * 24 * 3600 * 1000;
/// `last_seen_at` is written at most once per minute.
pub const TOUCH_EVERY_MS: i64 = 60_000;

/// 32 random bytes as 64 lowercase hex chars.
pub fn generate_secret() -> RedactedString {
    let bytes: [u8; 32] = rand::random();
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    RedactedString::new(s)
}

pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

/// A random id (16 bytes), for devices and other rows the engine makes itself.
pub fn fresh_id() -> Id {
    Id::from_bytes(rand::random())
}

/// Issues a token for `(user, client.device_id)` and stores only its hash. The previous row of
/// the same user and device is replaced; rows of other users are never touched.
pub fn issue_device(
    devices: &dyn DeviceRepo,
    user: &User,
    client: &ClientAuth,
    ip: Option<&str>,
    now: i64,
) -> Result<(Device, RedactedString)> {
    issue_device_with(devices, user, client, ip, now, false)
}

/// Like [`issue_device`]; `pin_login` marks a device that signed in with the PIN.
pub fn issue_device_with(
    devices: &dyn DeviceRepo,
    user: &User,
    client: &ClientAuth,
    ip: Option<&str>,
    now: i64,
    pin_login: bool,
) -> Result<(Device, RedactedString)> {
    let token = generate_secret();
    // A client without a device id must not share one with every other such client: an empty
    // id would make each login replace the previous sign-in of the same person.
    let device_id = if client.device_id.trim().is_empty() {
        format!("anon-{:032x}", rand::random::<u128>())
    } else {
        client.device_id.clone()
    };
    let device = Device {
        id: fresh_id(),
        user_id: user.id,
        device_id,
        name: client.device.clone(),
        app: client.client.clone(),
        app_version: client.version.clone(),
        token_hash: hash_token(token.expose()),
        created_at: now,
        last_seen_at: now,
        last_ip: ip.map(str::to_owned),
        pin_login,
    };
    let stored = devices.replace_on_login(device)?;
    Ok((stored, token))
}

/// Looks a token up by hash. Idle for more than 90 days is `Unauthenticated`. Touches the
/// device at most once per minute.
pub fn lookup_token(
    devices: &dyn DeviceRepo,
    token: &str,
    ip: Option<&str>,
    now: i64,
) -> Result<Device> {
    if token.is_empty() || token.len() > 256 {
        return Err(EngineError::Unauthenticated);
    }
    let device = devices
        .by_token_hash(&hash_token(token))?
        .ok_or(EngineError::Unauthenticated)?;
    if now - device.last_seen_at > TOKEN_IDLE_MS {
        let _ = devices.delete(device.id);
        return Err(EngineError::Unauthenticated);
    }
    if now - device.last_seen_at >= TOUCH_EVERY_MS {
        let _ = devices.touch(device.id, now, ip);
    }
    Ok(device)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use engine_domain::{Device, DeviceRepo, EngineError, Id, Policy, Result, User};

    use super::*;

    /// Just enough of a device store for the token rules.
    #[derive(Default)]
    struct MemDevices(Mutex<Vec<Device>>);

    impl DeviceRepo for MemDevices {
        fn replace_on_login(&self, device: Device) -> Result<Device> {
            let mut v = self.0.lock().unwrap();
            v.retain(|d| !(d.user_id == device.user_id && d.device_id == device.device_id));
            v.push(device.clone());
            Ok(device)
        }
        fn by_token_hash(&self, token_hash: &str) -> Result<Option<Device>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.token_hash == token_hash)
                .cloned())
        }
        fn touch(&self, id: Id, at: i64, ip: Option<&str>) -> Result<()> {
            let mut v = self.0.lock().unwrap();
            let d = v
                .iter_mut()
                .find(|d| d.id == id)
                .ok_or(EngineError::NotFound)?;
            d.last_seen_at = at;
            if let Some(ip) = ip {
                d.last_ip = Some(ip.to_owned());
            }
            Ok(())
        }
        fn list_seen_since(&self, since: i64) -> Result<Vec<Device>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|d| d.last_seen_at >= since)
                .cloned()
                .collect())
        }
        fn delete(&self, id: Id) -> Result<()> {
            let mut v = self.0.lock().unwrap();
            let before = v.len();
            v.retain(|d| d.id != id);
            (v.len() < before)
                .then_some(())
                .ok_or(EngineError::NotFound)
        }
        fn delete_for_user(&self, user: Id, except: Option<Id>) -> Result<u32> {
            let mut v = self.0.lock().unwrap();
            let before = v.len();
            v.retain(|d| d.user_id != user || Some(d.id) == except);
            Ok((before - v.len()) as u32)
        }
        fn prune_idle_before(&self, before: i64) -> Result<u32> {
            let mut v = self.0.lock().unwrap();
            let n = v.len();
            v.retain(|d| d.last_seen_at >= before);
            Ok((n - v.len()) as u32)
        }
    }

    fn user(n: u8) -> User {
        User {
            id: Id::from_bytes([n; 16]),
            name: format!("u{n}"),
            password_hash: None,
            auth_provider: "local".into(),
            pin_hash: None,
            policy: Policy::default(),
            config: serde_json::Value::Null,
            created_at: 0,
            last_login_at: None,
            failed_logins: 0,
            locked_until: None,
        }
    }

    fn client(device_id: &str) -> ClientAuth {
        ClientAuth {
            client: "Swiftly".into(),
            device: "Phone".into(),
            device_id: device_id.into(),
            version: "1".into(),
            token: None,
        }
    }

    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn the_store_sees_only_the_hash_and_the_hash_is_not_a_token() {
        let repo = MemDevices::default();
        let (stored, token) =
            issue_device(&repo, &user(1), &client("d1"), Some("10.0.0.2"), NOW).unwrap();
        let t = token.expose();
        assert_eq!(t.len(), 64);
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(stored.token_hash, hash_token(t));
        assert_ne!(stored.token_hash, t);
        assert_eq!(stored.last_ip.as_deref(), Some("10.0.0.2"));
        assert_eq!(lookup_token(&repo, t, None, NOW).unwrap().id, stored.id);
        for wrong in [stored.token_hash.as_str(), &t.to_uppercase(), &t[..63], ""] {
            assert!(
                matches!(
                    lookup_token(&repo, wrong, None, NOW),
                    Err(EngineError::Unauthenticated)
                ),
                "{wrong:?}"
            );
        }
        let long = "a".repeat(257);
        assert!(matches!(
            lookup_token(&repo, &long, None, NOW),
            Err(EngineError::Unauthenticated)
        ));
    }

    #[test]
    fn two_logins_never_share_a_token() {
        let repo = MemDevices::default();
        let (_, a) = issue_device(&repo, &user(1), &client("d1"), None, NOW).unwrap();
        let (_, b) = issue_device(&repo, &user(1), &client("d2"), None, NOW).unwrap();
        assert_ne!(a.expose(), b.expose());
        assert_ne!(generate_secret().expose(), generate_secret().expose());
    }

    #[test]
    fn the_same_device_replaces_its_token_and_other_rows_stay() {
        let repo = MemDevices::default();
        let (_, old) = issue_device(&repo, &user(1), &client("d1"), None, NOW).unwrap();
        let (_, other_user) = issue_device(&repo, &user(2), &client("d1"), None, NOW).unwrap();
        let (_, new) = issue_device(&repo, &user(1), &client("d1"), None, NOW + 1).unwrap();
        assert!(
            lookup_token(&repo, old.expose(), None, NOW + 1).is_err(),
            "rotated away"
        );
        assert!(lookup_token(&repo, new.expose(), None, NOW + 1).is_ok());
        assert!(
            lookup_token(&repo, other_user.expose(), None, NOW + 1).is_ok(),
            "the same device id of another person is never touched"
        );
        assert_eq!(repo.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn clients_without_a_device_id_each_get_their_own_row() {
        let repo = MemDevices::default();
        let (a, ta) = issue_device(&repo, &user(1), &client(""), None, NOW).unwrap();
        let (b, tb) = issue_device(&repo, &user(1), &client("  "), None, NOW).unwrap();
        assert!(a.device_id.starts_with("anon-") && b.device_id.starts_with("anon-"));
        assert_ne!(a.device_id, b.device_id);
        assert!(lookup_token(&repo, ta.expose(), None, NOW).is_ok());
        assert!(lookup_token(&repo, tb.expose(), None, NOW).is_ok());
    }

    #[test]
    fn last_seen_is_touched_at_most_once_a_minute() {
        let repo = MemDevices::default();
        let (d, token) = issue_device(&repo, &user(1), &client("d1"), None, NOW).unwrap();
        let t = token.expose();
        let seen = |repo: &MemDevices| repo.by_token_hash(&d.token_hash).unwrap().unwrap();
        lookup_token(&repo, t, Some("1.2.3.4"), NOW + TOUCH_EVERY_MS - 1).unwrap();
        assert_eq!(seen(&repo).last_seen_at, NOW, "inside the minute: no write");
        assert_eq!(seen(&repo).last_ip, None);
        lookup_token(&repo, t, Some("1.2.3.4"), NOW + TOUCH_EVERY_MS).unwrap();
        assert_eq!(seen(&repo).last_seen_at, NOW + TOUCH_EVERY_MS);
        assert_eq!(seen(&repo).last_ip.as_deref(), Some("1.2.3.4"));
    }

    #[test]
    fn an_idle_token_expires_after_ninety_days_and_its_row_goes() {
        let repo = MemDevices::default();
        let (_, token) = issue_device(&repo, &user(1), &client("d1"), None, NOW).unwrap();
        let t = token.expose();
        assert!(
            lookup_token(&repo, t, None, NOW + TOKEN_IDLE_MS).is_ok(),
            "exactly 90 days: alive"
        );
        // that use moved last_seen_at, so the next 90 days start there
        let last = NOW + TOKEN_IDLE_MS;
        assert!(lookup_token(&repo, t, None, last + TOKEN_IDLE_MS).is_ok());
        let later = last + TOKEN_IDLE_MS;
        assert!(matches!(
            lookup_token(&repo, t, None, later + TOKEN_IDLE_MS + 1),
            Err(EngineError::Unauthenticated)
        ));
        assert!(
            repo.0.lock().unwrap().is_empty(),
            "the expired row is removed"
        );
        assert!(
            lookup_token(&repo, t, None, later).is_err(),
            "and never comes back"
        );
    }
}
