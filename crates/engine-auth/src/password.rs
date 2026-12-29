//! Argon2id PHC strings (SECURITY.md 2.1): m=32 MiB, t=3, p=1, 16 byte salt, 32 byte tag.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use engine_domain::EngineError;

pub const MEMORY_KIB: u32 = 32 * 1024;
pub const ITERATIONS: u32 = 3;
pub const PARALLELISM: u32 = 1;
/// Longest accepted password in bytes and username in chars (400 before hashing).
pub const MAX_PASSWORD_BYTES: usize = 1024;
/// Shortest password any path may set (setup, admin create/patch, user change).
pub const MIN_PASSWORD_CHARS: usize = 8;
pub const MAX_USERNAME_CHARS: usize = 128;

/// The rule for an account name, local or from a provider: trimmed, 1 to `MAX_USERNAME_CHARS`
/// characters, no control characters.
pub fn valid_username(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.chars().count() <= MAX_USERNAME_CHARS && !n.chars().any(char::is_control)
}

/// Argon2 work is queued: at most `max_running` runs at once (32 MiB each), at most `max_waiting`
/// callers wait, and a waiter gives up after `timeout`. Past that the caller gets `Overloaded`
/// (HTTP 503 + Retry-After): a flood of logins can never pile up unbounded threads.
pub struct Gate {
    state: std::sync::Mutex<(u32, u32)>,
    freed: std::sync::Condvar,
    max_running: u32,
    max_waiting: u32,
    timeout: std::time::Duration,
    peak: std::sync::atomic::AtomicU32,
}

impl Gate {
    pub const fn new(max_running: u32, max_waiting: u32, timeout: std::time::Duration) -> Self {
        Gate {
            state: std::sync::Mutex::new((0, 0)),
            freed: std::sync::Condvar::new(),
            max_running,
            max_waiting,
            timeout,
            peak: std::sync::atomic::AtomicU32::new(0),
        }
    }

    fn overloaded(&self) -> EngineError {
        EngineError::Overloaded {
            retry_after: self.timeout.max(std::time::Duration::from_secs(1)),
        }
    }

    pub fn take(&self) -> Result<Permit<'_>, EngineError> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.0 >= self.max_running {
            if st.1 >= self.max_waiting {
                return Err(self.overloaded());
            }
            st.1 += 1;
            let deadline = std::time::Instant::now() + self.timeout;
            while st.0 >= self.max_running {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    st.1 -= 1;
                    return Err(self.overloaded());
                }
                st = self
                    .freed
                    .wait_timeout(st, left)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
            st.1 -= 1;
        }
        st.0 += 1;
        self.peak
            .fetch_max(st.0, std::sync::atomic::Ordering::SeqCst);
        Ok(Permit(self))
    }

    pub fn peak(&self) -> u32 {
        self.peak.load(std::sync::atomic::Ordering::SeqCst)
    }
}

pub struct Permit<'a>(&'a Gate);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        st.0 -= 1;
        self.0.freed.notify_one();
    }
}

/// 2 runs at once, 32 waiting, each waits 5 s at most.
static GATE: Gate = Gate::new(2, 32, std::time::Duration::from_secs(5));

fn hasher() -> Result<Argon2<'static>, EngineError> {
    let params = Params::new(MEMORY_KIB, ITERATIONS, PARALLELISM, Some(32))
        .map_err(|e| EngineError::Io(format!("argon2 params: {e}")))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// The one length rule for a NEW password: 8 to 1024 bytes. Imported hashes skip it (they stay as they are).
pub fn check_new_password(password: &str) -> Result<(), EngineError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(EngineError::invalid(
            "password",
            "use at least 8 characters",
        ));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(EngineError::invalid("password", "too long"));
    }
    Ok(())
}

pub fn hash_password(password: &str) -> Result<String, EngineError> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(EngineError::invalid("password", "too long"));
    }
    let _permit = GATE.take()?;
    let salt_bytes: [u8; 16] = rand::random();
    let salt =
        SaltString::encode_b64(&salt_bytes).map_err(|e| EngineError::Io(format!("salt: {e}")))?;
    hasher()?
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| EngineError::Io(format!("argon2: {e}")))
}

/// Constant-time verify. A malformed hash never verifies. `Err(Overloaded)` when the Argon2
/// queue is full or the wait ran out: the caller answers 503, it does not treat it as a wrong password.
pub fn try_verify_password(hash: &str, password: &str) -> Result<bool, EngineError> {
    // A hash copied from a Jellyfin database: verified once, replaced by Argon2 after the login.
    if crate::legacy::looks_like_jellyfin(hash) {
        let _permit = GATE.take()?;
        return Ok(crate::legacy::verify_jellyfin(hash, password));
    }
    let Ok(parsed) = PasswordHash::new(hash) else {
        return Ok(false);
    };
    let _permit = GATE.take()?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

/// [`try_verify_password`] where an overloaded queue counts as "does not match".
pub fn verify_password(hash: &str, password: &str) -> bool {
    try_verify_password(hash, password).unwrap_or(false)
}

/// Same work for an unknown user (no timing difference, SEC-02): verifies against a fixed dummy.
pub fn try_verify_password_or_dummy(
    hash: Option<&str>,
    password: &str,
) -> Result<bool, EngineError> {
    match hash {
        Some(h) => try_verify_password(h, password),
        None => {
            try_verify_password(dummy_hash(), password)?;
            Ok(false)
        }
    }
}

/// [`try_verify_password_or_dummy`] where an overloaded queue counts as "does not match".
pub fn verify_password_or_dummy(hash: Option<&str>, password: &str) -> bool {
    try_verify_password_or_dummy(hash, password).unwrap_or(false)
}

static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Computes the dummy hash for unknown users. Called once at start: when it fails the server must
/// not start, because a fallback (empty or cheap hash) would be a timing oracle for user names.
pub fn init_dummy_hash() -> Result<(), EngineError> {
    store_dummy(&DUMMY, hash_password("dummy-password-for-timing"))
}

/// Stores a computed dummy hash; a failed or empty one is an error and leaves the cell empty.
fn store_dummy(
    cell: &std::sync::OnceLock<String>,
    computed: Result<String, EngineError>,
) -> Result<(), EngineError> {
    if cell.get().is_some() {
        return Ok(());
    }
    let h = computed?;
    if !h.starts_with("$argon2id$") {
        return Err(EngineError::Io(
            "dummy password hash is not an Argon2 hash".into(),
        ));
    }
    let _ = cell.set(h);
    Ok(())
}

fn dummy_hash() -> &'static str {
    // Normally set at start. A caller that skipped `init_dummy_hash` computes it on first use;
    // if that fails there is no cheap stand-in: panic rather than leak a timing difference.
    DUMMY.get_or_init(|| {
        hash_password("dummy-password-for-timing")
            .unwrap_or_else(|_| panic!("dummy password hash could not be computed"))
    })
}

/// True when the stored hash was made with weaker parameters than ours (rehash on login).
pub fn needs_rehash(hash: &str) -> bool {
    if crate::legacy::looks_like_jellyfin(hash) {
        return true;
    }
    let Ok(parsed) = PasswordHash::new(hash) else {
        return true;
    };
    let get = |k: &str| {
        parsed
            .params
            .get(k)
            .and_then(|v| v.decimal().ok())
            .unwrap_or(0)
    };
    parsed.algorithm.as_str() != "argon2id"
        || get("m") < MEMORY_KIB
        || get("t") < ITERATIONS
        || get("p") < PARALLELISM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_format_and_verify() {
        let h = hash_password("hunter22!").unwrap_or_default();
        assert!(h.starts_with("$argon2id$v=19$m=32768,t=3,p=1$"), "{h}");
        assert!(verify_password(&h, "hunter22!"));
        assert!(!verify_password(&h, "hunter23!"));
        assert!(!verify_password("garbage", "x"));
        assert!(!needs_rehash(&h));
    }

    #[test]
    fn weaker_params_need_rehash() {
        let weak = "$argon2id$v=19$m=4096,t=1,p=1$c29tZXNhbHRzb21lc2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";
        assert!(needs_rehash(weak));
    }

    #[test]
    fn overlong_password_is_refused_before_hashing() {
        assert!(hash_password(&"a".repeat(2000)).is_err());
    }

    #[test]
    fn at_most_two_runs_at_once() {
        let h = hash_password("x").unwrap_or_default();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let h = h.clone();
                std::thread::spawn(move || verify_password(&h, "x"))
            })
            .collect();
        for t in threads {
            assert!(t.join().unwrap_or(false));
        }
        assert!(GATE.peak() <= 2);
    }

    #[test]
    fn unknown_user_never_verifies() {
        assert!(!verify_password_or_dummy(None, "x"));
    }

    #[test]
    fn full_queue_and_timeout_give_overloaded_not_threads() {
        use std::time::Duration;
        let g = Gate::new(1, 1, Duration::from_millis(150));
        let first = g.take().expect("first run");
        std::thread::scope(|sc| {
            // One waiter fits and times out.
            let waiter = sc.spawn(|| g.take().map(|_| ()));
            std::thread::sleep(Duration::from_millis(40));
            // The queue (1 waiter) is full: refused at once, no waiting.
            let t = std::time::Instant::now();
            let refused = g.take();
            assert!(matches!(refused, Err(EngineError::Overloaded { .. })));
            assert!(t.elapsed() < Duration::from_millis(100));
            assert!(matches!(
                waiter.join().expect("waiter"),
                Err(EngineError::Overloaded { .. })
            ));
        });
        drop(first);
        assert!(g.take().is_ok(), "slot is free again");
    }

    #[test]
    fn failed_dummy_hash_is_an_error_and_never_a_fallback() {
        let cell = std::sync::OnceLock::new();
        assert!(store_dummy(&cell, Err(EngineError::Io("boom".into()))).is_err());
        assert!(store_dummy(&cell, Ok(String::new())).is_err());
        assert!(cell.get().is_none(), "no empty or cheap stand-in is kept");
    }

    #[test]
    fn dummy_hash_is_a_real_argon2_hash_after_init() {
        init_dummy_hash().expect("dummy hash");
        assert!(dummy_hash().starts_with("$argon2id$"));
    }
}
