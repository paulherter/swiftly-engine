//! App passwords (the Navidrome pattern): a long random secret per user and app, made on demand,
//! shown once. OpenSubsonic's token login (`t = md5(secret + salt)`) needs the secret itself, so it
//! is stored sealed with the master key (ChaCha20-Poly1305, the id of the row as associated data),
//! never the user's own password hash. The same secret is the user's `apiKey`; a blake3 hash of
//! it finds the row without opening every secret. Rows live in one setting, so a restore of the
//! database restores them and nothing else is needed. The person's own password gets the same
//! treatment (a sealed copy, switch `music.apps_use_password`), see `PasswordVault`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use engine_domain::{EngineError, Id, Result, SettingRepo, User};
use engine_requests::crypto::Seal;
use md5::{Digest, Md5};
use rand::RngCore;
use serde_json::{Value, json};

const SETTING: &str = "subsonic.app_passwords";
/// `{ "<user id hex>": "<sealed password hex>" }`: the person's own password, sealed like an app
/// password so a token sign-in (`md5(password + salt)`) can be checked. The id of the person is
/// the associated data, prefixed so a blob cannot pass for an app-password row.
const ACCOUNT_SETTING: &str = "subsonic.account_passwords";
/// The admin switch (default on); off deletes every sealed copy.
const SWITCH_SETTING: &str = "music.apps_use_password";
const ACCOUNT_AAD: &[u8] = b"account-password:";
/// Most app passwords one person holds.
pub const MAX_PER_USER: usize = 20;
const MAX_NAME_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: Id,
    user: Id,
    name: String,
    key_hash: String,
    sealed_hex: String,
    created_at: i64,
}

/// What a list shows: never the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPasswordInfo {
    pub id: Id,
    pub name: String,
    pub created_at: i64,
}

#[derive(Clone)]
pub struct AppPasswords {
    inner: Arc<Inner>,
}

struct Inner {
    settings: Arc<dyn SettingRepo>,
    seal: Seal,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    write: Mutex<()>,
    /// One slow password check at a time (see `auth::own_password`).
    slow: Mutex<()>,
    /// The last password of a person that was found right since the start: a keyed hash of it and
    /// of the password hash it was right for. In memory only, the key too.
    checked: Mutex<HashMap<Id, [u8; 32]>>,
    checked_key: [u8; 32],
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn key_hash(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}

/// Equal without an early exit.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// The `t` of a token login: the hex md5 of the secret followed by the salt.
pub fn token_for(secret: &str, salt: &str) -> String {
    let mut h = Md5::new();
    h.update(secret.as_bytes());
    h.update(salt.as_bytes());
    hex(&h.finalize())
}

impl AppPasswords {
    pub fn new(
        settings: Arc<dyn SettingRepo>,
        master: &[u8],
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        AppPasswords {
            inner: Arc::new(Inner {
                settings,
                seal: Seal::new(master),
                clock,
                write: Mutex::new(()),
                slow: Mutex::new(()),
                checked: Mutex::default(),
                checked_key: rand::random(),
            }),
        }
    }

    fn load(&self) -> Result<Vec<Row>> {
        let Some(Value::Array(rows)) = self.inner.settings.get(SETTING)? else {
            return Ok(Vec::new());
        };
        Ok(rows
            .iter()
            .filter_map(|r| {
                Some(Row {
                    id: Id::from_hex(r.get("id")?.as_str()?).ok()?,
                    user: Id::from_hex(r.get("user")?.as_str()?).ok()?,
                    name: r.get("name")?.as_str()?.to_owned(),
                    key_hash: r.get("keyHash")?.as_str()?.to_owned(),
                    sealed_hex: r.get("sealed")?.as_str()?.to_owned(),
                    created_at: r.get("createdAt")?.as_i64()?,
                })
            })
            .collect())
    }

    fn store(&self, rows: &[Row]) -> Result<()> {
        let list: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.id.to_string(),
                    "user": r.user.to_string(),
                    "name": r.name,
                    "keyHash": r.key_hash,
                    "sealed": r.sealed_hex,
                    "createdAt": r.created_at,
                })
            })
            .collect();
        self.inner
            .settings
            .set(SETTING, Value::Array(list), (self.inner.clock)())
    }

    /// Makes an app password for `user`; the secret is returned this once.
    pub fn create(&self, user: Id, name: &str) -> Result<(AppPasswordInfo, String)> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(EngineError::invalid(
                "name",
                "1 to 60 characters, the name of the app",
            ));
        }
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        let mut rows = self.load()?;
        if rows.iter().filter(|r| r.user == user).count() >= MAX_PER_USER {
            return Err(EngineError::invalid(
                "name",
                "at most 20 app passwords per person",
            ));
        }
        let mut raw = [0u8; 24];
        rand::rng().fill_bytes(&mut raw);
        let secret = hex(&raw);
        let id = Id::from_bytes(rand::random::<[u8; 16]>());
        let sealed = self.inner.seal.seal(&secret, id.as_bytes());
        let row = Row {
            id,
            user,
            name: name.to_owned(),
            key_hash: key_hash(&secret),
            sealed_hex: hex(&sealed),
            created_at: (self.inner.clock)(),
        };
        let info = AppPasswordInfo {
            id,
            name: row.name.clone(),
            created_at: row.created_at,
        };
        rows.push(row);
        self.store(&rows)?;
        Ok((info, secret))
    }

    pub fn list(&self, user: Id) -> Result<Vec<AppPasswordInfo>> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|r| r.user == user)
            .map(|r| AppPasswordInfo {
                id: r.id,
                name: r.name,
                created_at: r.created_at,
            })
            .collect())
    }

    /// Removes one of `user`'s app passwords; `NotFound` for another person's or an unknown id.
    pub fn delete(&self, user: Id, id: Id) -> Result<()> {
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        let mut rows = self.load()?;
        let before = rows.len();
        rows.retain(|r| !(r.id == id && r.user == user));
        if rows.len() == before {
            return Err(EngineError::NotFound);
        }
        self.store(&rows)
    }

    /// The person an `apiKey` belongs to.
    pub fn user_for_key(&self, key: &str) -> Result<Option<Id>> {
        let want = key_hash(key);
        Ok(self
            .load()?
            .into_iter()
            .find(|r| same(&r.key_hash, &want))
            .map(|r| r.user))
    }

    fn secrets_of(&self, user: Id) -> Result<Vec<String>> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|r| r.user == user)
            .filter_map(|r| {
                let blob = unhex(&r.sealed_hex)?;
                self.inner.seal.open(&blob, r.id.as_bytes())
            })
            .collect())
    }

    /// The turn for a slow password check.
    pub(crate) fn slow_check(&self) -> MutexGuard<'_, ()> {
        self.inner.slow.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn checked_mark(&self, user: &User, password: &str) -> Option<blake3::Hash> {
        let hash = user.password_hash.as_deref()?;
        let mut h = blake3::Hasher::new_keyed(&self.inner.checked_key);
        h.update(&(hash.len() as u64).to_le_bytes());
        h.update(hash.as_bytes());
        h.update(password.as_bytes());
        Some(h.finalize())
    }

    /// Whether this very password was found right before and is still the person's own.
    pub(crate) fn checked_before(&self, user: &User, password: &str) -> bool {
        let Some(mark) = self.checked_mark(user, password) else {
            return false;
        };
        let map = self.inner.checked.lock().unwrap_or_else(|p| p.into_inner());
        // `blake3::Hash` compares in constant time.
        map.get(&user.id)
            .is_some_and(|m| blake3::Hash::from_bytes(*m) == mark)
    }

    pub(crate) fn note_checked(&self, user: &User, password: &str) {
        if let Some(mark) = self.checked_mark(user, password) {
            let mut map = self.inner.checked.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(user.id, *mark.as_bytes());
        }
    }

    /// Whether `given` is one of the person's app passwords.
    pub fn matches(&self, user: Id, given: &str) -> Result<bool> {
        let mut ok = false;
        for s in self.secrets_of(user)? {
            ok |= same(&s, given);
        }
        Ok(ok)
    }

    /// Whether `token` is `md5(secret + salt)` for one of the person's app passwords.
    pub fn token_ok(&self, user: Id, token: &str, salt: &str) -> Result<bool> {
        let want = token.to_ascii_lowercase();
        let mut ok = false;
        for s in self.secrets_of(user)? {
            ok |= same(&token_for(&s, salt), &want);
        }
        Ok(ok)
    }

    /// Whether `token` is `md5(password + salt)` for the person's own password, through its
    /// sealed copy. `current_hash` is the person's password hash right now: a copy made for any
    /// other hash (password changed by any path, even the command line) never matches.
    pub fn account_token_ok(
        &self,
        user: Id,
        current_hash: Option<&str>,
        token: &str,
        salt: &str,
    ) -> Result<bool> {
        let Some(hash) = current_hash else {
            return Ok(false);
        };
        let want = token.to_ascii_lowercase();
        Ok(self
            .account_secret(user, hash)
            .is_some_and(|s| same(&token_for(&s, salt), &want)))
    }

    fn switch_on(&self) -> bool {
        !matches!(
            self.inner.settings.get(SWITCH_SETTING),
            Ok(Some(Value::Bool(false)))
        )
    }

    fn hash_tag(hash: &str) -> String {
        blake3::hash(hash.as_bytes()).to_hex().to_string()
    }

    fn account_aad(user: Id, tag: &str) -> Vec<u8> {
        [ACCOUNT_AAD, user.as_bytes().as_slice(), tag.as_bytes()].concat()
    }

    /// A failed read is an error, never an empty map: the map is written back as a whole.
    fn load_accounts(&self) -> Result<serde_json::Map<String, Value>> {
        Ok(match self.inner.settings.get(ACCOUNT_SETTING)? {
            Some(Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        })
    }

    fn store_accounts(&self, m: serde_json::Map<String, Value>) -> Result<()> {
        self.inner
            .settings
            .set(ACCOUNT_SETTING, Value::Object(m), (self.inner.clock)())
    }

    /// The person's sealed password, opened; `None` when there is none, the switch is off or the
    /// copy was made for another password hash than `hash`.
    fn account_secret(&self, user: Id, hash: &str) -> Option<String> {
        if !self.switch_on() {
            return None;
        }
        let tag = Self::hash_tag(hash);
        let m = self.load_accounts().ok()?;
        let e = m.get(&user.to_string())?;
        if !same(e.get("tag")?.as_str()?, &tag) {
            return None;
        }
        let blob = unhex(e.get("sealed")?.as_str()?)?;
        self.inner.seal.open(&blob, &Self::account_aad(user, &tag))
    }
}

impl engine_core::PasswordVault for AppPasswords {
    fn remember(&self, user: Id, password: &str, hash: &str) {
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        // Checked under the lock, so a switch-off cannot slip in between.
        if !self.switch_on() {
            return;
        }
        // A sign-in with an unchanged password writes nothing.
        if self
            .account_secret(user, hash)
            .is_some_and(|old| same(&old, password))
        {
            return;
        }
        let tag = Self::hash_tag(hash);
        let sealed = self
            .inner
            .seal
            .seal(password, &Self::account_aad(user, &tag));
        let Ok(mut m) = self.load_accounts() else {
            tracing::warn!("could not read the sealed copies of the passwords");
            return;
        };
        m.insert(
            user.to_string(),
            json!({ "tag": tag, "sealed": hex(&sealed) }),
        );
        if self.store_accounts(m).is_err() {
            tracing::warn!("could not store the sealed copy of a password");
        }
    }

    fn forget(&self, user: Id) {
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        let Ok(mut m) = self.load_accounts() else {
            tracing::warn!("could not read the sealed copies of the passwords");
            return;
        };
        if m.remove(&user.to_string()).is_some() && self.store_accounts(m).is_err() {
            tracing::warn!("could not delete the sealed copy of a password");
        }
    }

    fn forget_apps(&self, user: Id) -> Result<()> {
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        let mut rows = self.load()?;
        let before = rows.len();
        rows.retain(|r| r.user != user);
        if rows.len() == before {
            return Ok(());
        }
        self.store(&rows)
    }

    fn enabled(&self) -> bool {
        self.switch_on()
    }

    fn set_enabled(&self, on: bool) -> Result<()> {
        let _g = self.inner.write.lock().unwrap_or_else(|p| p.into_inner());
        let now = (self.inner.clock)();
        self.inner
            .settings
            .set(SWITCH_SETTING, Value::Bool(on), now)?;
        if !on {
            self.store_accounts(serde_json::Map::new())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings whose reads of the sealed copies fail while `broken` is set.
    #[derive(Default)]
    struct Shaky {
        rows: Mutex<HashMap<String, Value>>,
        broken: std::sync::atomic::AtomicBool,
    }

    impl SettingRepo for Shaky {
        fn get(&self, key: &str) -> Result<Option<Value>> {
            if key == ACCOUNT_SETTING && self.broken.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(EngineError::Db("the read failed".into()));
            }
            Ok(self.rows.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: Value, _now: i64) -> Result<()> {
            self.rows.lock().unwrap().insert(key.into(), value);
            Ok(())
        }
        fn list(&self) -> Result<Vec<(String, Value)>> {
            Ok(Vec::new())
        }
        fn remove(&self, key: &str) -> Result<()> {
            self.rows.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn a_failed_read_does_not_drop_the_sealed_copies_of_the_others() {
        use engine_core::PasswordVault;
        use std::sync::atomic::Ordering;
        let settings = Arc::new(Shaky::default());
        let repo: Arc<dyn SettingRepo> = Arc::clone(&settings) as _;
        let apps = AppPasswords::new(repo, &[7; 32], Arc::new(|| 1));
        let (anna, ben) = (Id::from_bytes([1; 16]), Id::from_bytes([2; 16]));
        apps.remember(anna, "anna's password", "hash a");
        assert!(apps.account_secret(anna, "hash a").is_some());

        settings.broken.store(true, Ordering::SeqCst);
        apps.remember(ben, "ben's password", "hash b");
        settings.broken.store(false, Ordering::SeqCst);
        assert_eq!(
            apps.account_secret(anna, "hash a").as_deref(),
            Some("anna's password")
        );
    }

    #[test]
    fn md5_known_answer() {
        // RFC 1321: MD5("abc"); the split between secret and salt does not matter.
        assert_eq!(token_for("a", "bc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])), Some(vec![0, 1, 254, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn same_compares_whole_values() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
    }
}
