//! `swiftly-notice-v1`: a notice encrypted for one phone. X25519 (one key pair per message and the
//! engine's own), HKDF-SHA256, ChaCha20-Poly1305. The relay and Apple carry it and cannot read,
//! change or forge it. `relay/testvectors/notice-v1.json` holds exact bytes; every side tests them.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use curve25519_dalek::MontgomeryPoint;
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroizing;

pub const SCHEME: &str = "swiftly-notice-v1";
/// Most bytes of the padded text; the relay refuses more.
pub const MAX_PLAIN: usize = 1024;
const BLOCK: usize = 64;

/// What a phone shows and where a tap leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub id: i64,
    pub event: String,
    pub title: String,
    pub sub: String,
    pub item_id: Option<String>,
    pub request_id: Option<String>,
    pub issue_id: Option<String>,
    /// Unix ms, as in `GET /me/notices`.
    pub created_at: i64,
}

impl Content {
    fn json(&self, title: &str, sub: &str) -> String {
        json!({
            "id": self.id, "event": self.event, "title": title, "sub": sub,
            "itemId": self.item_id, "requestId": self.request_id, "issueId": self.issue_id,
            "createdAt": self.created_at,
        })
        .to_string()
    }

    /// The text to encrypt: at most [`MAX_PLAIN`] bytes, the second line is shortened first.
    pub fn plaintext(&self) -> String {
        let (mut title, mut sub) = (self.title.clone(), self.sub.clone());
        loop {
            let text = self.json(&title, &sub);
            if text.len() <= MAX_PLAIN {
                return text;
            }
            let over = text.len() - MAX_PLAIN;
            let line = if sub.is_empty() { &mut title } else { &mut sub };
            if line.is_empty() {
                return text;
            }
            // Never cut too much: a character is at most six bytes in JSON (\u001f).
            let keep = line.chars().count().saturating_sub((over / 6).max(1) + 1);
            *line = line.chars().take(keep).collect();
            if keep > 0 {
                line.push('…');
            }
        }
    }
}

/// The public half of an X25519 private key.
pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    MontgomeryPoint::mul_base_clamped(*private).to_bytes()
}

/// `None` for an all-zero result: the other side sent a point that makes every secret the same.
fn shared(private: &[u8; 32], public: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>> {
    let s = Zeroizing::new(MontgomeryPoint(*public).mul_clamped(*private).to_bytes());
    (*s != [0; 32]).then_some(s)
}

/// A phone's public key from its text; `None` when it is not one to encrypt for.
pub fn device_key(text: &str) -> Option<[u8; 32]> {
    let key: [u8; 32] = B64.decode(text).ok()?.try_into().ok()?;
    shared(&[0x55; 32], &key).map(|_| key)
}

fn message_key(
    ephemeral: &[u8; 32],
    engine: &[u8; 32],
    ephemeral_public: &[u8; 32],
    device_public: &[u8; 32],
) -> Option<Zeroizing<[u8; 32]>> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(ephemeral);
    ikm[32..].copy_from_slice(engine);
    let salt = [*ephemeral_public, *device_public].concat();
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(&salt), &*ikm)
        .expand(SCHEME.as_bytes(), &mut *key)
        .ok()?;
    Some(key)
}

fn aad(device_id: &str) -> Vec<u8> {
    [SCHEME.as_bytes(), device_id.as_bytes()].concat()
}

/// Encrypts for one phone; a fresh key pair and nonce every time.
pub fn seal(
    engine_private: &[u8; 32],
    device_public: &[u8; 32],
    device_id: &str,
    plaintext: &str,
) -> Option<String> {
    let ephemeral = Zeroizing::new(rand::random::<[u8; 32]>());
    seal_with(
        engine_private,
        device_public,
        device_id,
        plaintext,
        &ephemeral,
        &rand::random(),
    )
}

/// [`seal`] with a given key pair and nonce, for the shared test vectors only: the same two must
/// never encrypt two messages.
#[doc(hidden)]
pub fn seal_with(
    engine_private: &[u8; 32],
    device_public: &[u8; 32],
    device_id: &str,
    plaintext: &str,
    ephemeral: &[u8; 32],
    nonce: &[u8; 12],
) -> Option<String> {
    let e = public_key(ephemeral);
    let key = message_key(
        &*shared(ephemeral, device_public)?,
        &*shared(engine_private, device_public)?,
        &e,
        device_public,
    )?;
    let mut padded = plaintext.as_bytes().to_vec();
    padded.resize(padded.len().max(1).next_multiple_of(BLOCK), b' ');
    if padded.len() > MAX_PLAIN {
        return None;
    }
    let c = ChaCha20Poly1305::new(Key::from_slice(&*key))
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &padded,
                aad: &aad(device_id),
            },
        )
        .ok()?;
    // Written by hand to keep the order of the vectors.
    Some(format!(
        r#"{{"v":1,"e":"{}","n":"{}","c":"{}"}}"#,
        B64.encode(e),
        B64.encode(nonce),
        B64.encode(c)
    ))
}

/// Opens an envelope the way a phone does. The engine itself never needs it; its tests do.
pub fn open(
    device_private: &[u8; 32],
    engine_public: &[u8; 32],
    device_id: &str,
    envelope: &str,
) -> Option<String> {
    let v: Value = serde_json::from_str(envelope).ok()?;
    if v["v"] != 1 {
        return None;
    }
    let bytes = |key: &str| B64.decode(v[key].as_str()?).ok();
    let e: [u8; 32] = bytes("e")?.try_into().ok()?;
    let n: [u8; 12] = bytes("n")?.try_into().ok()?;
    let device_public = public_key(device_private);
    let key = message_key(
        &*shared(device_private, &e)?,
        &*shared(device_private, engine_public)?,
        &e,
        &device_public,
    )?;
    let plain = ChaCha20Poly1305::new(Key::from_slice(&*key))
        .decrypt(
            Nonce::from_slice(&n),
            Payload {
                msg: &bytes("c")?,
                aad: &aad(device_id),
            },
        )
        .ok()?;
    String::from_utf8(plain).ok()
}
