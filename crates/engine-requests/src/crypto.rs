//! Arr API keys at rest (SECURITY.md 2.2): ChaCha20-Poly1305 (RustCrypto), keyed by a BLAKE3
//! derivation of `master.key`. Layout: version(1) | nonce(12) | ciphertext+tag(16). The service id
//! is the associated data, so a blob copied to another service row does not open.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;
use zeroize::Zeroizing;

const VERSION: u8 = 1;
const NONCE: usize = 12;
const TAG: usize = 16;

#[derive(Clone)]
pub struct Seal {
    key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for Seal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Seal(..)")
    }
}

impl Seal {
    pub fn new(master: &[u8]) -> Seal {
        Seal {
            key: Zeroizing::new(blake3::derive_key("swiftly-engine api-key v1", master)),
        }
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(Key::from_slice(&*self.key))
    }

    /// `aad`: the id of the service the key belongs to.
    pub fn seal(&self, plain: &str, aad: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE];
        rand::rng().fill_bytes(&mut nonce);
        let ct = self
            .cipher()
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plain.as_bytes(),
                    aad,
                },
            )
            .unwrap_or_default();
        let mut out = Vec::with_capacity(1 + NONCE + ct.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    /// `None` for a wrong key, a wrong service, a tampered, an unknown-version or a short blob.
    pub fn open(&self, blob: &[u8], aad: &[u8]) -> Option<String> {
        if blob.len() < 1 + NONCE + TAG || blob[0] != VERSION {
            return None;
        }
        let (nonce, ct) = blob[1..].split_at(NONCE);
        let plain = self
            .cipher()
            .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad })
            .ok()?;
        String::from_utf8(plain).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper() {
        let s = Seal::new(b"master-one");
        let blob = s.seal("abcd1234secret", b"svc-1");
        assert_eq!(blob[0], 1);
        assert!(!blob.windows(6).any(|w| w == b"secret"));
        assert_eq!(s.open(&blob, b"svc-1").as_deref(), Some("abcd1234secret"));
        assert_eq!(Seal::new(b"master-two").open(&blob, b"svc-1"), None);
        assert_eq!(s.open(&blob, b"svc-2"), None, "bound to its service");
        let mut bad = blob.clone();
        bad[14] ^= 1;
        assert_eq!(s.open(&bad, b"svc-1"), None);
        let mut v2 = blob.clone();
        v2[0] = 2;
        assert_eq!(s.open(&v2, b"svc-1"), None);
        assert_eq!(s.open(&blob[..10], b"svc-1"), None);
        assert_ne!(s.seal("x", b"a"), s.seal("x", b"a"));
    }
}
