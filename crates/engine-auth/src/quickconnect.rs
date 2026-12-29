//! In-memory Quick Connect store (SECURITY.md 2.3): 6-digit display code, 32-byte secret kept
//! only as a blake3 hash, TTL 5 min, one approval, one collection, bounded size, 60 s sweep.

use std::collections::HashMap;
use std::sync::Mutex;

use engine_domain::Id;
use swiftly_proto::auth::RedactedString;

use crate::header::ClientAuth;
use crate::token::{generate_secret, hash_token};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QcLimits {
    pub ttl_ms: i64,
    pub max_open: usize,
    pub max_per_ip: usize,
}

impl Default for QcLimits {
    fn default() -> Self {
        QcLimits {
            ttl_ms: 5 * 60_000,
            max_open: 1000,
            // A household: up to 10 browsers/TVs waiting for a code behind one address.
            max_per_ip: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QcError {
    /// Store full or too many open codes for this IP (503 / 429).
    Busy,
    /// No such code or secret.
    Unknown,
    Expired,
    NotApproved,
}

/// What `initiate` returns: the secret goes only to the requester, the code is shown on screen.
#[derive(Debug, Clone)]
pub struct QcPending {
    pub code: String,
    pub secret: RedactedString,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
struct Entry {
    code: String,
    ip_key: String,
    client: ClientAuth,
    created_at: i64,
    approved_by: Option<Id>,
}

pub struct QuickConnectStore {
    limits: QcLimits,
    // key: blake3(secret)
    open: Mutex<HashMap<String, Entry>>,
}

impl QuickConnectStore {
    pub fn new(limits: QcLimits) -> Self {
        QuickConnectStore {
            limits,
            open: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        match self.open.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    pub fn initiate(
        &self,
        ip_key: &str,
        client: &ClientAuth,
        now: i64,
    ) -> Result<QcPending, QcError> {
        let mut map = self.lock();
        let ttl = self.limits.ttl_ms;
        map.retain(|_, e| now - e.created_at < ttl);
        // The same device asking again (a reloaded login page) replaces its own unapproved code
        // instead of piling up a second one; other devices behind the same address keep theirs.
        if !client.device_id.is_empty() {
            map.retain(|_, e| {
                !(e.ip_key == ip_key
                    && e.approved_by.is_none()
                    && e.client.device_id == client.device_id)
            });
        }
        if map.len() >= self.limits.max_open {
            return Err(QcError::Busy);
        }
        // Only open codes count: an approved one is just waiting to be collected (and goes at once).
        if map
            .values()
            .filter(|e| e.ip_key == ip_key && e.approved_by.is_none())
            .count()
            >= self.limits.max_per_ip
        {
            return Err(QcError::Busy);
        }
        let code = loop {
            let n: u32 = rand::random_range(0..1_000_000);
            let c = format!("{n:06}");
            if !map.values().any(|e| e.code == c) {
                break c;
            }
        };
        let secret = generate_secret();
        let mut client = client.clone();
        client.token = None;
        map.insert(
            hash_token(secret.expose()),
            Entry {
                code: code.clone(),
                ip_key: ip_key.to_owned(),
                client,
                created_at: now,
                approved_by: None,
            },
        );
        Ok(QcPending {
            code,
            secret,
            created_at: now,
        })
    }

    /// A device signed out or left: its unapproved codes go at once, so they never fill the cap.
    pub fn forget_device(&self, device_id: &str) {
        if device_id.is_empty() {
            return;
        }
        self.lock()
            .retain(|_, e| !(e.approved_by.is_none() && e.client.device_id == device_id));
    }

    /// Every sign-in of this person ended: a code they approved that nobody collected yet goes too.
    pub fn forget_user(&self, user: Id) {
        self.lock().retain(|_, e| e.approved_by != Some(user));
    }

    /// Whether `initiate` would only replace an unapproved code of this very device (no new entry).
    pub fn would_replace(&self, ip_key: &str, client: &ClientAuth, now: i64) -> bool {
        !client.device_id.is_empty()
            && self.lock().values().any(|e| {
                e.ip_key == ip_key
                    && e.approved_by.is_none()
                    && e.client.device_id == client.device_id
                    && now - e.created_at < self.limits.ttl_ms
            })
    }

    /// State of a pending request by secret: `(code, approved, requester)`.
    pub fn status(&self, secret: &str, now: i64) -> Result<(String, bool, ClientAuth), QcError> {
        let map = self.lock();
        let e = map.get(&hash_token(secret)).ok_or(QcError::Unknown)?;
        if now - e.created_at >= self.limits.ttl_ms {
            return Err(QcError::Expired);
        }
        Ok((e.code.clone(), e.approved_by.is_some(), e.client.clone()))
    }

    /// A signed-in user approves a code. Returns the requester so callers can show it.
    pub fn authorize(&self, code: &str, user: Id, now: i64) -> Result<ClientAuth, QcError> {
        let mut map = self.lock();
        let e = map
            .values_mut()
            .find(|e| e.code == code)
            .ok_or(QcError::Unknown)?;
        if now - e.created_at >= self.limits.ttl_ms {
            return Err(QcError::Expired);
        }
        // One approval: a second user can not take an approved code over.
        if e.approved_by.is_some() {
            return Err(QcError::Unknown);
        }
        e.approved_by = Some(user);
        Ok(e.client.clone())
    }

    /// What the approving device shows before it decides: the requester and whether the code was
    /// already approved. An expired code is `Expired`.
    pub fn info(&self, code: &str, now: i64) -> Result<(ClientAuth, bool, i64), QcError> {
        let map = self.lock();
        let e = map
            .values()
            .find(|e| e.code == code)
            .ok_or(QcError::Unknown)?;
        if now - e.created_at >= self.limits.ttl_ms {
            return Err(QcError::Expired);
        }
        Ok((
            e.client.clone(),
            e.approved_by.is_some(),
            e.created_at + self.limits.ttl_ms,
        ))
    }

    /// A signed-in user refuses a code: the entry goes, the requester's poll then ends as unknown.
    /// An already approved code can not be denied (the requester may be collecting it).
    pub fn deny(&self, code: &str, now: i64) -> Result<(), QcError> {
        let mut map = self.lock();
        let key = map
            .iter()
            .find(|(_, e)| e.code == code)
            .map(|(k, e)| (k.clone(), e.created_at, e.approved_by.is_some()));
        let (key, created, approved) = key.ok_or(QcError::Unknown)?;
        if now - created >= self.limits.ttl_ms {
            return Err(QcError::Expired);
        }
        if approved {
            return Err(QcError::Unknown);
        }
        map.remove(&key);
        Ok(())
    }

    /// The one collection: returns the approving user and the requester, then deletes the entry.
    pub fn take(&self, secret: &str, now: i64) -> Result<(Id, ClientAuth), QcError> {
        let mut map = self.lock();
        let key = hash_token(secret);
        let e = map.get(&key).ok_or(QcError::Unknown)?;
        if now - e.created_at >= self.limits.ttl_ms {
            map.remove(&key);
            return Err(QcError::Expired);
        }
        let Some(user) = e.approved_by else {
            return Err(QcError::NotApproved);
        };
        let client = e.client.clone();
        map.remove(&key);
        Ok((user, client))
    }

    /// The 60 s sweep: removes expired entries, returns how many went.
    pub fn sweep(&self, now: i64) -> usize {
        let mut map = self.lock();
        let before = map.len();
        let ttl = self.limits.ttl_ms;
        map.retain(|_, e| now - e.created_at < ttl);
        before - map.len()
    }

    pub fn open_count(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> QuickConnectStore {
        QuickConnectStore::new(QcLimits::default())
    }

    #[test]
    fn code_alone_never_yields_a_session_and_collects_once() {
        let s = store();
        let c = ClientAuth::default();
        let p = s.initiate("ip", &c, 0).unwrap();
        assert_eq!(p.code.len(), 6);
        assert!(matches!(s.take("not-the-secret", 1), Err(QcError::Unknown)));
        assert!(matches!(
            s.take(p.secret.expose(), 1),
            Err(QcError::NotApproved)
        ));
        let user = Id::from_bytes([7; 16]);
        assert!(s.authorize(&p.code, user, 2).is_ok());
        assert_eq!(s.take(p.secret.expose(), 3).map(|(u, _)| u), Ok(user));
        assert!(matches!(
            s.take(p.secret.expose(), 4),
            Err(QcError::Unknown)
        ));
    }

    #[test]
    fn info_and_deny() {
        let s = store();
        let p = s.initiate("ip", &ClientAuth::default(), 0).unwrap();
        let (_, approved, exp) = s.info(&p.code, 1).unwrap();
        assert!(!approved);
        assert_eq!(exp, 5 * 60_000);
        assert!(matches!(s.info("999999x", 1), Err(QcError::Unknown)));
        assert!(matches!(s.info(&p.code, 5 * 60_000), Err(QcError::Expired)));
        s.deny(&p.code, 2).unwrap();
        assert!(matches!(
            s.status(p.secret.expose(), 3),
            Err(QcError::Unknown)
        ));
        let q = s.initiate("ip", &ClientAuth::default(), 0).unwrap();
        s.authorize(&q.code, Id::from_bytes([1; 16]), 1).unwrap();
        assert!(matches!(s.deny(&q.code, 2), Err(QcError::Unknown)));
    }

    #[test]
    fn a_code_is_approved_once() {
        let s = store();
        let p = s.initiate("ip", &ClientAuth::default(), 0).unwrap();
        assert!(s.authorize(&p.code, Id::from_bytes([1; 16]), 1).is_ok());
        assert!(s.authorize(&p.code, Id::from_bytes([2; 16]), 2).is_err());
        assert_eq!(
            s.take(p.secret.expose(), 3).map(|(u, _)| u),
            Ok(Id::from_bytes([1; 16]))
        );
    }

    #[test]
    fn expiry_and_sweep() {
        let s = store();
        let p = s.initiate("ip", &ClientAuth::default(), 0).unwrap();
        assert!(matches!(
            s.status(p.secret.expose(), 300_001),
            Err(QcError::Expired)
        ));
        assert_eq!(s.sweep(300_000 + 60_000), 1);
        assert_eq!(s.open_count(), 0);
    }

    #[test]
    fn per_ip_and_total_limits() {
        let s = store();
        let c = ClientAuth::default();
        for _ in 0..10 {
            assert!(s.initiate("a", &c, 0).is_ok());
        }
        assert_eq!(s.initiate("a", &c, 0).err(), Some(QcError::Busy));
        let small = QuickConnectStore::new(QcLimits {
            max_open: 2,
            ..QcLimits::default()
        });
        assert!(small.initiate("x", &c, 0).is_ok());
        assert!(small.initiate("y", &c, 0).is_ok());
        assert_eq!(small.initiate("z", &c, 0).err(), Some(QcError::Busy));
    }

    #[test]
    fn the_same_device_replaces_its_open_code_instead_of_filling_the_ip() {
        let s = store();
        let c = ClientAuth {
            device_id: "web-1".into(),
            ..ClientAuth::default()
        };
        let first = s.initiate("a", &c, 0).unwrap();
        for _ in 0..10 {
            assert!(s.would_replace("a", &c, 0));
            assert!(s.initiate("a", &c, 0).is_ok());
        }
        assert_eq!(s.open_count(), 1);
        assert!(s.status(first.secret.expose(), 0).is_err());
        assert!(!s.would_replace("b", &c, 0));
        let other = ClientAuth {
            device_id: "tv".into(),
            ..ClientAuth::default()
        };
        assert!(s.initiate("a", &other, 0).is_ok());
        assert_eq!(s.open_count(), 2);
    }

    fn dev(id: &str) -> ClientAuth {
        ClientAuth {
            device_id: id.into(),
            ..ClientAuth::default()
        }
    }

    #[test]
    fn a_household_of_fresh_devices_and_sign_outs_never_fills_the_address() {
        let s = store();
        for round in 0..5 {
            for d in 0..6 {
                assert!(
                    s.initiate("home", &dev(&format!("b{round}-{d}")), 0)
                        .is_ok()
                );
            }
            for d in 0..6 {
                s.forget_device(&format!("b{round}-{d}"));
            }
        }
        assert_eq!(s.open_count(), 0);
        // Six browsers open at once, plus a seventh after a collected code.
        for d in 0..6 {
            assert!(s.initiate("home", &dev(&format!("w{d}")), 0).is_ok());
        }
        let p = s.initiate("home", &dev("tv"), 0).unwrap();
        s.authorize(&p.code, Id::from_bytes([1; 16]), 1).unwrap();
        assert!(s.initiate("home", &dev("late"), 2).is_ok());
    }

    #[test]
    fn a_flood_of_fresh_devices_meets_the_cap_and_approved_codes_do_not_count() {
        let s = store();
        let ok = (0..100)
            .filter(|n| s.initiate("flood", &dev(&format!("d{n}")), 0).is_ok())
            .count();
        assert_eq!(ok, 10);
        assert_eq!(s.initiate("flood", &dev("x"), 0).err(), Some(QcError::Busy));
        assert!(s.initiate("other", &dev("y"), 0).is_ok());
        s.forget_device("d0");
        assert!(s.initiate("flood", &dev("x"), 0).is_ok());
    }
}
