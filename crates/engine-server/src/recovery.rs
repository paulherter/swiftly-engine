//! The recovery code. Service keys (TMDB, Radarr, Seerr ...) lie sealed in the database, and what
//! opens them, `keys/master.key`, is never part of a backup: whoever finds one reads none of them.
//! The recovery code is that key written as text, so an administrator can keep it somewhere else
//! and give it back after a restore on a new machine. It works for every backup ever made.

use std::path::Path;

use engine_db::Store;
use engine_domain::requests::ArrRepo;
use engine_domain::{Id, NotifyRepo, ScrobbleRepo, SettingRepo, UserRepo, WatchSyncRepo};
use engine_requests::crypto::Seal;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{acoustid, requests, setup_backend};

const KEY: usize = 32;
/// Finds typing mistakes; 35 bytes are 56 letters.
const CHECK: usize = 3;

fn check(key: &[u8]) -> [u8; CHECK] {
    let d = blake3::derive_key("swiftly-engine recovery-code v1", key);
    [d[0], d[1], d[2]]
}

/// The code of a key: 14 groups of four letters and digits.
#[must_use]
pub fn code_of(key: &[u8]) -> String {
    let mut raw = Zeroizing::new(key.to_vec());
    raw.extend_from_slice(&check(key));
    let text = Zeroizing::new(data_encoding::BASE32_NOPAD.encode(&raw));
    let mut out = String::with_capacity(text.len() * 5 / 4);
    for (i, c) in text.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

/// The key of a code; spaces, dashes and small letters do not matter. `None`: mistyped.
#[must_use]
pub fn key_of(code: &str) -> Option<Zeroizing<Vec<u8>>> {
    let text: Zeroizing<String> = Zeroizing::new(
        code.chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| match c.to_ascii_uppercase() {
                // Not in the alphabet, but they look like these.
                '0' => 'O',
                '1' => 'I',
                '8' => 'B',
                c => c,
            })
            .collect(),
    );
    let raw = Zeroizing::new(data_encoding::BASE32_NOPAD.decode(text.as_bytes()).ok()?);
    if raw.len() != KEY + CHECK {
        return None;
    }
    let (key, sum) = raw.split_at(KEY);
    (check(key) == sum).then(|| Zeroizing::new(key.to_vec()))
}

/// One sealed value in the database.
struct Sealed {
    /// The service as the administrator knows it.
    name: String,
    blob: Vec<u8>,
    aad: Vec<u8>,
    /// It belongs to what `SWIFTLY_MUSIC` switches.
    music: bool,
}

/// Hex values in the settings: `(setting, field of the object, name, associated data)`. The
/// associated data are part of what is stored, so they never change.
const IN_SETTINGS: [(&str, &str, &str, &[u8]); 9] = [
    (
        "metadata.tmdb_key_sealed",
        "",
        "TMDB",
        setup_backend::TMDB_AAD,
    ),
    ("seerr.key_sealed", "", "Seerr", setup_backend::SEERR_AAD),
    ("music.acoustid_key_sealed", "", "AcoustID", acoustid::AAD),
    (
        "scrobble.lastfm.secret",
        "",
        "Last.fm",
        b"scrobble:lastfm:secret",
    ),
    (
        "subtitles.opensubtitles",
        "apiKey",
        "OpenSubtitles",
        b"subtitles:api-key",
    ),
    ("music_requests.lidarr", "key", "Lidarr", b"music-lidarr"),
    ("music_requests.slskd", "key", "Soulseek", b"music-slskd"),
    (
        "music_requests.usenet",
        "prowlarrKey",
        "Prowlarr",
        b"music-usenet",
    ),
    (
        "music_requests.usenet",
        "sabKey",
        "SABnzbd",
        b"music-usenet",
    ),
];

fn unhex(s: &str) -> Vec<u8> {
    data_encoding::HEXLOWER_PERMISSIVE
        .decode(s.as_bytes())
        .unwrap_or_default()
}

/// Everything in the database that `master.key` opens. The sealed copies of the people's own
/// passwords (music apps) and the relay's own keys are left out: the next sign-in and the relay
/// client make them again.
fn sealed(store: &Store) -> engine_domain::Result<Vec<Sealed>> {
    let mut all = Vec::new();
    for (key, field, name, aad) in IN_SETTINGS {
        let v = SettingRepo::get(store, key)?.unwrap_or(Value::Null);
        let v = if field.is_empty() { &v } else { &v[field] };
        if let Some(hex) = v.as_str().filter(|h| !h.is_empty()) {
            all.push(Sealed {
                name: name.to_owned(),
                blob: unhex(hex),
                aad: aad.to_vec(),
                // Lidarr is there without the switch.
                music: key.starts_with("music") && key != "music_requests.lidarr",
            });
        }
    }
    for (key, field, name) in [
        ("hooks.scheduled", "url_sealed", "Geplante Aufrufe"),
        ("subsonic.app_passwords", "sealed", "App-Passwörter"),
    ] {
        let rows = SettingRepo::get(store, key)?.unwrap_or(Value::Null);
        for r in rows.as_array().into_iter().flatten() {
            if let (Some(hex), Some(id)) = (
                r[field].as_str(),
                r["id"].as_str().and_then(|i| Id::from_hex(i).ok()),
            ) {
                all.push(Sealed {
                    name: name.to_owned(),
                    blob: unhex(hex),
                    aad: id.as_bytes().to_vec(),
                    music: false,
                });
            }
        }
    }
    for s in ArrRepo::list(store)? {
        if let Some(blob) = s.api_key_enc {
            all.push(Sealed {
                name: s.name,
                blob,
                aad: s.id.to_string().into_bytes(),
                music: false,
            });
        }
    }
    for t in NotifyRepo::list(store)? {
        all.push(Sealed {
            name: t.name,
            blob: t.url_sealed,
            aad: t.id.as_bytes().to_vec(),
            music: false,
        });
    }
    for u in UserRepo::list(store)? {
        for a in store.scrobble_accounts(u.id)? {
            all.push(Sealed {
                name: match a.service {
                    engine_domain::ScrobbleService::ListenBrainz => "ListenBrainz",
                    engine_domain::ScrobbleService::LastFm => "Last.fm",
                }
                .to_owned(),
                blob: a.secret_sealed,
                aad: format!("scrobble:{}:{}", u.id, a.service.as_str()).into_bytes(),
                music: false,
            });
        }
    }
    for l in store.watch_links(engine_scrobble::simkl::SERVICE)? {
        all.push(Sealed {
            name: "Simkl".to_owned(),
            aad: format!("watch:{}:{}", l.user_id, l.service).into_bytes(),
            blob: l.secret_sealed,
            music: false,
        });
    }
    Ok(all)
}

/// The services whose stored key does not open with `master` (`None`: there is no key file). `music` false leaves out the music
/// services behind the switch: while it is off there is no page to enter such a key.
#[must_use]
pub fn unreadable(store: &Store, master: Option<&[u8]>, music: bool) -> Vec<String> {
    let seal = master.map(Seal::new);
    let mut names = Vec::new();
    for s in sealed(store).unwrap_or_default() {
        if s.music && !music {
            continue;
        }
        let opens = seal
            .as_ref()
            .is_some_and(|k| k.open(&s.blob, &s.aad).is_some());
        if !opens && !names.contains(&s.name) {
            names.push(s.name);
        }
    }
    names
}

/// Why a code was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeError {
    Mistyped,
    /// It opens nothing in this database.
    OtherServer,
    Failed(String),
}

/// Puts the key of `code` in place of `keys/master.key`; the key of now stays next to it. A code
/// that opens none of the keys stored here is refused; without any stored key there is nothing to
/// tell by, and nothing to lose. `Ok(false)`: that key is in use already.
/// The server reads the key at start.
pub fn enter(config_dir: &Path, store: &Store, code: &str, stamp: &str) -> Result<bool, CodeError> {
    let key = key_of(code).ok_or(CodeError::Mistyped)?;
    if requests::stored_master_key(config_dir).is_some_and(|k| *k == *key) {
        return Ok(false);
    }
    let seal = Seal::new(&key);
    let all = sealed(store).map_err(|e| CodeError::Failed(e.to_string()))?;
    if !all.is_empty() && !all.iter().any(|s| seal.open(&s.blob, &s.aad).is_some()) {
        return Err(CodeError::OtherServer);
    }
    requests::replace_master_key(config_dir, &key, stamp).map_err(CodeError::Failed)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_survives_paper_and_a_typo_is_found() {
        let key: Vec<u8> = (0u8..32).map(|b| b.wrapping_mul(37)).collect();
        let code = code_of(&key);
        assert_eq!(code.len(), 56 + 13);
        assert_eq!(key_of(&code).unwrap().as_slice(), key);
        let sloppy = code.to_lowercase().replace('-', " ").replace('o', "0");
        assert_eq!(key_of(&sloppy).unwrap().as_slice(), key);
        let first = if code.starts_with('A') { "B" } else { "A" };
        assert!(key_of(&format!("{first}{}", &code[1..])).is_none());
        assert!(key_of(&code[..code.len() - 5]).is_none());
        assert!(key_of("").is_none());
    }
}
