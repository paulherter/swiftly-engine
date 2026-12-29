//! The shared bytes of `relay/testvectors/`: this side makes and reads exactly what the relay
//! (PHP), Node and CryptoKit do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signature, SigningKey};
use engine_notify::envelope::{self, Content};
use engine_notify::{engine_id, proof_of_work, sign_request};
use serde_json::Value;
use sha2::{Digest, Sha256};

const NOTICE: &str = include_str!("../../../../relay/testvectors/notice-v1.json");
const REQUEST: &str = include_str!("../../../../relay/testvectors/request-v1.json");

fn hex(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn key(v: &Value) -> [u8; 32] {
    hex(v).try_into().unwrap()
}

#[test]
fn envelopes_have_exactly_the_shared_bytes() {
    let v: Value = serde_json::from_str(NOTICE).unwrap();
    assert_eq!(v["scheme"], envelope::SCHEME);
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 3);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let (device, engine) = (key(&c["devicePrivate"]), key(&c["enginePrivate"]));
        assert_eq!(envelope::public_key(&device), key(&c["devicePublic"]));
        assert_eq!(envelope::public_key(&engine), key(&c["enginePublic"]));
        let (id, text) = (
            c["deviceId"].as_str().unwrap(),
            c["plaintext"].as_str().unwrap(),
        );
        let wire = envelope::seal_with(
            &engine,
            &key(&c["devicePublic"]),
            id,
            text,
            &key(&c["ephemeralPrivate"]),
            &hex(&c["nonce"]).try_into().unwrap(),
        )
        .unwrap();
        assert_eq!(wire, c["wire"].as_str().unwrap(), "{name}");
        let open = envelope::open(&device, &key(&c["enginePublic"]), id, &wire).unwrap();
        assert_eq!(open.len() as u64, c["paddedLength"].as_u64().unwrap());
        assert_eq!(open.trim_end_matches(' '), text, "{name}");
    }
}

#[test]
fn what_must_not_open_does_not_open() {
    let v: Value = serde_json::from_str(NOTICE).unwrap();
    let mut names = Vec::new();
    for c in v["reject"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let open = envelope::open(
            &key(&c["devicePrivate"]),
            &key(&c["enginePublic"]),
            c["deviceId"].as_str().unwrap(),
            c["wire"].as_str().unwrap(),
        );
        assert_eq!(open, None, "{name}");
        names.push(name);
    }
    assert!(names.contains(&"all-zero-ephemeral"), "{names:?}");
}

/// The sending side of the all-zero rule: points that make every shared secret zero are neither
/// accepted from an app nor encrypted for.
#[test]
fn a_key_that_makes_the_secret_zero_is_refused() {
    let mut one = [0u8; 32];
    one[0] = 1;
    // p - 1 and p, two more points of small order.
    let mut minus_one = [0xff; 32];
    (minus_one[0], minus_one[31]) = (0xec, 0x7f);
    let mut zero_again = minus_one;
    zero_again[0] = 0xed;
    for bad in [[0u8; 32], one, minus_one, zero_again] {
        assert_eq!(envelope::device_key(&B64.encode(bad)), None);
        assert_eq!(envelope::seal(&[7; 32], &bad, "id", "{}"), None);
    }
    let good = envelope::public_key(&[9; 32]);
    assert_eq!(envelope::device_key(&B64.encode(good)), Some(good));
    assert_eq!(envelope::device_key("AAAA"), None);
    assert_eq!(envelope::device_key("not base64!"), None);
}

#[test]
fn requests_are_signed_with_the_shared_bytes() {
    let v: Value = serde_json::from_str(REQUEST).unwrap();
    let e = &v["engine"];
    let sign = SigningKey::from_bytes(&key(&e["seed"]));
    let public = sign.verifying_key().to_bytes();
    assert_eq!(public, key(&e["public"]));
    assert_eq!(engine_id(&public), e["engineId"].as_str().unwrap());
    for c in v["cases"].as_array().unwrap() {
        let sig = sign_request(
            &sign,
            c["path"].as_str().unwrap(),
            c["headers"]["X-Ts"].as_str().unwrap().parse().unwrap(),
            c["body"].as_str().unwrap(),
        );
        assert_eq!(
            sig,
            c["headers"]["X-Sig"].as_str().unwrap(),
            "{}",
            c["name"]
        );
    }
    for c in v["reject"].as_array().unwrap() {
        let h = &c["headers"];
        let hash: String = Sha256::digest(c["body"].as_str().unwrap().as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let message = format!(
            "swiftly-relay-v1\n{}\n{}\n{}\n{hash}",
            c["method"].as_str().unwrap(),
            c["path"].as_str().unwrap(),
            h["X-Ts"].as_str().unwrap()
        );
        let sig = B64.decode(h["X-Sig"].as_str().unwrap()).unwrap();
        let sig = Signature::from_slice(&sig).unwrap();
        assert!(
            sign.verifying_key()
                .verify_strict(message.as_bytes(), &sig)
                .is_err(),
            "{}",
            c["name"]
        );
    }
}

#[test]
fn the_proof_of_work_is_the_shared_one() {
    let v: Value = serde_json::from_str(REQUEST).unwrap();
    let public = key(&v["engine"]["public"]);
    let pow = proof_of_work(&public, &|| false).unwrap();
    assert_eq!(pow, v["register"]["pow"].as_str().unwrap());
    // A key that needs more than a moment stops when the server does.
    let mut hard = [0u8; 32];
    while proof_of_work(&hard, &|| true).is_some() {
        hard[0] += 1;
    }
}

#[test]
fn a_long_notice_is_shortened_until_the_relay_takes_it() {
    let content = |title: String, sub: String| Content {
        id: i64::MAX,
        event: "music_request_available".into(),
        title,
        sub,
        item_id: Some("0".repeat(36)),
        request_id: Some("0".repeat(36)),
        issue_id: Some("0".repeat(36)),
        created_at: i64::MAX,
    };
    let short = content("Dune".into(), "sub".into()).plaintext();
    let v: Value = serde_json::from_str(&short).unwrap();
    assert_eq!((&v["title"], &v["sub"]), (&"Dune".into(), &"sub".into()));
    // Letters of one, two and four bytes, and ones JSON writes with six.
    for c in ["a", "ß", "🎬", "\u{1}", "\""] {
        let v: Value = {
            let text = content("Dune".into(), c.repeat(5000)).plaintext();
            assert!(
                text.len() <= envelope::MAX_PLAIN && text.len() > 900,
                "{c:?}"
            );
            serde_json::from_str(&text).unwrap()
        };
        assert_eq!(v["title"], "Dune", "the second line goes first");
        assert!(v["sub"].as_str().unwrap().ends_with('…'));
        let text = content(c.repeat(5000), c.repeat(5000)).plaintext();
        assert!(
            text.len() <= envelope::MAX_PLAIN && text.len() > 900,
            "{c:?}"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["sub"], "");
        let device = [3; 32];
        let sealed = envelope::seal(&[7; 32], &envelope::public_key(&device), "id", &text).unwrap();
        assert!(!sealed.contains(&c.repeat(4)));
        assert_eq!(
            envelope::open(&device, &envelope::public_key(&[7; 32]), "id", &sealed)
                .unwrap()
                .trim_end_matches(' '),
            text
        );
    }
}
