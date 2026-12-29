//! Jellyfin password hashes (read from a copied `jellyfin.db`, verified on the first login only).
//!
//! Jellyfin 10.11 (`PasswordHash.cs`, `CryptographyProvider.cs`) stores `$<id>$iterations=<n>$<salt hex>$<hash hex>`
//! with two verifiable ids: `PBKDF2-SHA512` (64 byte output, the default) and `PBKDF2` (HMAC-SHA1, 32 byte
//! output). Everything else cannot be verified. After a good login the caller rehashes with Argon2.

use pbkdf2::pbkdf2_hmac;

/// More than this is refused: a hostile file must not turn a login into minutes of work.
const MAX_ITERATIONS: u32 = 2_000_000;

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Sha512,
    Sha1,
}

struct Parsed {
    kind: Kind,
    iterations: u32,
    salt: Vec<u8>,
    hash: Vec<u8>,
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn parse(stored: &str) -> Option<Parsed> {
    let rest = stored.strip_prefix('$')?;
    let mut parts = rest.split('$');
    let kind = match parts.next()? {
        "PBKDF2-SHA512" => Kind::Sha512,
        "PBKDF2" => Kind::Sha1,
        _ => return None,
    };
    let params = parts.next()?;
    let salt = unhex(parts.next()?)?;
    let hash = unhex(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let iterations: u32 = params
        .split(',')
        .find_map(|p| p.strip_prefix("iterations="))?
        .parse()
        .ok()?;
    if iterations == 0 || iterations > MAX_ITERATIONS || hash.is_empty() || hash.len() > 64 {
        return None;
    }
    Some(Parsed {
        kind,
        iterations,
        salt,
        hash,
    })
}

/// True when `stored` is a Jellyfin PBKDF2 hash that this build can verify.
pub fn is_jellyfin_hash(stored: &str) -> bool {
    parse(stored).is_some()
}

/// True when `stored` has Jellyfin's shape (`$PBKDF2…`), verifiable or not.
pub fn looks_like_jellyfin(stored: &str) -> bool {
    stored.starts_with("$PBKDF2")
}

/// Constant-time check of `password` against a Jellyfin hash. Unsupported or malformed hashes never verify.
pub fn verify_jellyfin(stored: &str, password: &str) -> bool {
    let Some(p) = parse(stored) else {
        return false;
    };
    let mut out = vec![0u8; p.hash.len()];
    match p.kind {
        Kind::Sha512 => {
            pbkdf2_hmac::<sha2::Sha512>(password.as_bytes(), &p.salt, p.iterations, &mut out)
        }
        Kind::Sha1 => {
            pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), &p.salt, p.iterations, &mut out)
        }
    }
    out.iter()
        .zip(&p.hash)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02X}")).collect()
    }

    fn make(kind: &str, iterations: u32, salt: &[u8], password: &str) -> String {
        let (len, sha1) = if kind == "PBKDF2" {
            (32, true)
        } else {
            (64, false)
        };
        let mut out = vec![0u8; len];
        if sha1 {
            pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), salt, iterations, &mut out);
        } else {
            pbkdf2_hmac::<sha2::Sha512>(password.as_bytes(), salt, iterations, &mut out);
        }
        format!(
            "${kind}$iterations={iterations}${}${}",
            hex(salt),
            hex(&out)
        )
    }

    #[test]
    fn sha512_hash_in_jellyfins_format_verifies() {
        let h = make("PBKDF2-SHA512", 1000, b"0123456789abcdef", "correct horse");
        assert!(verify_jellyfin(&h, "correct horse"));
        assert!(!verify_jellyfin(&h, "correct horsf"));
        assert!(!verify_jellyfin(&h, ""));
        assert!(is_jellyfin_hash(&h));
    }

    #[test]
    fn sha1_variant_verifies() {
        let h = make("PBKDF2", 500, b"saltsaltsaltsalt", "pw");
        assert!(verify_jellyfin(&h, "pw"));
        assert!(!verify_jellyfin(&h, "px"));
    }

    // RFC 6070 test vector 2 (HMAC-SHA1, "password"/"salt", 2 iterations) written in Jellyfin's layout.
    #[test]
    fn rfc6070_vector() {
        let h = "$PBKDF2$iterations=2$73616C74$EA6C014DC72D6F8CCD1ED92ACE1D41F0D8DE8957";
        assert!(parse(h).is_some());
        // 20 byte output is what RFC 6070 gives; Jellyfin asks for 32, so compare the prefix instead.
        let mut out = [0u8; 20];
        pbkdf2_hmac::<sha1::Sha1>(b"password", b"salt", 2, &mut out);
        assert_eq!(hex(&out), "EA6C014DC72D6F8CCD1ED92ACE1D41F0D8DE8957");
        assert!(verify_jellyfin(h, "password"));
    }

    #[test]
    fn junk_and_unknown_ids_never_verify() {
        for h in [
            "",
            "$",
            "$SHA1$ABCD",
            "$PBKDF2-SHA512$iterations=1000$ZZ$AA",
            "$PBKDF2-SHA512$iterations=0$AA$AA",
            "$PBKDF2-SHA512$iterations=99999999$AA$AA",
            "$PBKDF2-SHA512$AA$AA",
            "$PBKDF2-SHA512$iterations=10$AA$AA$AA",
        ] {
            assert!(!verify_jellyfin(h, "x"), "{h}");
            assert!(!is_jellyfin_hash(h), "{h}");
        }
    }

    #[test]
    fn iteration_cap_rejects_before_any_hashing() {
        let at_cap = format!("$PBKDF2$iterations={MAX_ITERATIONS}$AA$AA");
        let over = format!("$PBKDF2$iterations={}$AA$AA", MAX_ITERATIONS + 1);
        let huge = "$PBKDF2-SHA512$iterations=4294967295$AA$AA";
        assert!(parse(&at_cap).is_some());
        let t = std::time::Instant::now();
        for h in [over.as_str(), huge] {
            assert!(parse(h).is_none() && !is_jellyfin_hash(h) && !verify_jellyfin(h, "x"));
        }
        assert!(
            t.elapsed() < std::time::Duration::from_millis(50),
            "no PBKDF2 ran"
        );
    }
}
