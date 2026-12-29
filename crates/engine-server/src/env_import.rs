//! One source per value: the environment is only read once for a few values that used to live
//! there (the TMDB key, the Seerr address and key, `SWIFTLY_ANONYMOUS_IMAGES`). The first start that
//! finds one copies it into the settings database and notes that in `settings.migrated`; from then
//! on the database alone decides and the environment is ignored. Secrets are sealed like the ones
//! the setup wizard saves and never logged.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_core::settings::{Key, Settings};
use engine_db::Store;
use engine_requests::crypto::Seal;
use swiftly_net::redact::Secret;

use crate::setup_backend::{SEERR_AAD, TMDB_AAD, hex};

const TMDB_STEP: &str = "env-tmdb-key";
const SEERR_STEP: &str = "env-seerr";
const IMAGES_STEP: &str = "env-anonymous-images";

fn settings(store: &Store) -> Settings {
    Settings::new(Arc::new(store.clone()))
}

/// The TMDB key given in the environment or a key file, copied into the database on the first
/// start. Returns the key the caller should still treat as "from the environment": `None` once the
/// database holds it (it is picked from there), the key itself only when it could not be saved, so
/// nothing stops working.
pub fn tmdb_key(
    store: &Store,
    config_dir: &Path,
    env_key: Option<Secret>,
    now: i64,
) -> Option<Secret> {
    let key = env_key?;
    let st = settings(store);
    if st.done(TMDB_STEP).unwrap_or(true) {
        // Imported before (or the notes can not be read): the database decides.
        return None;
    }
    let Ok(master) = crate::requests::load_master_key(config_dir) else {
        return Some(key);
    };
    let sealed = hex(&Seal::new(&master).seal(key.expose(), TMDB_AAD));
    if st.set_string(Key::TmdbKeySealed, &sealed, now).is_err()
        || st.mark_done(TMDB_STEP, now).is_err()
    {
        return Some(key);
    }
    tracing::info!(
        "the TMDB key from the environment was copied into the settings once; change it on the settings page from now on"
    );
    None
}

/// The Seerr address (`SWIFTLY_SEERR_URL`) and key file (`SWIFTLY_SEERR_KEY_FILE`), copied into the
/// database on the first start that has both. `url` and `key_file` are what the environment says.
pub fn seerr(
    store: &Store,
    master: &[u8],
    url: Option<String>,
    key_file: Option<PathBuf>,
    now: i64,
) {
    let url = url.filter(|u| !u.trim().is_empty());
    let (url, file) = match (url, key_file) {
        (None, None) => return,
        (Some(u), Some(f)) => (u, f),
        _ => {
            tracing::warn!(
                "Set both SWIFTLY_SEERR_URL and SWIFTLY_SEERR_KEY_FILE to connect a Seerr from the environment, or enter it in the settings."
            );
            return;
        }
    };
    let st = settings(store);
    if st.done(SEERR_STEP).unwrap_or(true) {
        return;
    }
    let key = match crate::seerr::read_key(&file) {
        Ok(k) => k,
        Err(e) => {
            tracing::warn!("The Seerr key file {e}. Enter the Seerr in the settings instead.");
            return;
        }
    };
    let base = match engine_requests::net::parse_base_url(&url) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(
                "SWIFTLY_SEERR_URL is not usable ({e}). Enter the Seerr in the settings instead."
            );
            return;
        }
    };
    let sealed = hex(&Seal::new(master).seal(&key, SEERR_AAD));
    let saved = st
        .set_string(Key::SeerrUrl, base.as_str().trim_end_matches('/'), now)
        .and_then(|()| st.set_string(Key::SeerrKeySealed, &sealed, now))
        .and_then(|()| st.mark_done(SEERR_STEP, now));
    match saved {
        Ok(()) => tracing::info!(
            "the Seerr from the environment was copied into the settings once; change it in the settings from now on"
        ),
        Err(e) => tracing::warn!(error = %e, "the Seerr from the environment could not be saved"),
    }
}

/// Whether item pictures load without a token. `env_anonymous` is what the configuration says
/// (default true). A `false` there is copied into the database on the first start; after that the
/// database value (`images.anonymous`, default true) alone decides.
pub fn anonymous_images(settings: &Settings, env_anonymous: bool, now: i64) -> bool {
    if !env_anonymous && !settings.done(IMAGES_STEP).unwrap_or(true) {
        let saved = settings
            .set_bool(Key::ImagesAnonymous, false, now)
            .and_then(|()| settings.mark_done(IMAGES_STEP, now));
        if let Err(e) = saved {
            tracing::warn!(error = %e, "SWIFTLY_ANONYMOUS_IMAGES could not be saved; it is used for this run only");
            return false;
        }
    }
    settings.get_bool(Key::ImagesAnonymous).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn store(dir: &Path) -> Store {
        Store::open(&dir.join("engine.db"), engine_db::DbOptions::default()).unwrap()
    }

    fn secret(s: &str) -> Secret {
        Secret::new(s.to_owned())
    }

    /// The environment key lands sealed in the database once; a later, different value changes
    /// nothing, and the database key is what the server picks.
    #[test]
    fn the_tmdb_key_is_copied_once_and_then_the_database_wins() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        assert!(
            tmdb_key(&s, d.path(), None, 1).is_none(),
            "no env, nothing to copy"
        );
        assert!(tmdb_key(&s, d.path(), Some(secret("first-key")), 2).is_none());
        let master = crate::requests::load_master_key(d.path()).unwrap();
        let saved = crate::setup_backend::stored_tmdb(&s, &master).unwrap();
        assert_eq!(saved, "first-key");
        // The environment changes later: ignored.
        assert!(tmdb_key(&s, d.path(), Some(secret("second-key")), 3).is_none());
        assert_eq!(
            crate::setup_backend::stored_tmdb(&s, &master).unwrap(),
            "first-key"
        );
        // The settings page replaces the key; the environment still does not come back.
        let st = settings(&s);
        st.set_string(
            Key::TmdbKeySealed,
            &hex(&Seal::new(&master).seal("page-key", TMDB_AAD)),
            4,
        )
        .unwrap();
        assert!(tmdb_key(&s, d.path(), Some(secret("first-key")), 5).is_none());
        assert_eq!(
            crate::setup_backend::stored_tmdb(&s, &master).unwrap(),
            "page-key"
        );
    }

    /// Nothing about the key is written where a log could pick it up: the notes hold only a name.
    #[test]
    fn the_notes_never_hold_the_key() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        tmdb_key(&s, d.path(), Some(secret("super-secret-key")), 1);
        let st = settings(&s);
        assert_eq!(st.get_string(Key::Migrated).unwrap(), "env-tmdb-key");
        assert!(
            !st.get_string(Key::TmdbKeySealed)
                .unwrap()
                .contains("super-secret")
        );
    }

    #[test]
    fn the_seerr_from_the_environment_is_copied_once() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        let master = crate::requests::load_master_key(d.path()).unwrap();
        let file = d.path().join("seerr-key");
        std::fs::write(&file, "seerr-api-key\n").unwrap();
        // Only one of the two: nothing happens.
        seerr(&s, &master, Some("http://seerr.local:5055".into()), None, 1);
        assert!(crate::setup_backend::stored_seerr(&s, &master).is_none());
        seerr(
            &s,
            &master,
            Some("http://seerr.local:5055/".into()),
            Some(file.clone()),
            2,
        );
        assert_eq!(
            crate::setup_backend::stored_seerr(&s, &master),
            Some((
                "http://seerr.local:5055".to_owned(),
                "seerr-api-key".to_owned()
            ))
        );
        // The environment points elsewhere later: ignored, and so is a removed key file.
        std::fs::write(&file, "other-key\n").unwrap();
        seerr(
            &s,
            &master,
            Some("http://other.local".into()),
            Some(file),
            3,
        );
        assert_eq!(
            crate::setup_backend::stored_seerr(&s, &master).unwrap().0,
            "http://seerr.local:5055"
        );
    }

    #[test]
    fn a_bad_seerr_environment_saves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        let master = crate::requests::load_master_key(d.path()).unwrap();
        let missing = d.path().join("none");
        seerr(
            &s,
            &master,
            Some("http://seerr.local".into()),
            Some(missing),
            1,
        );
        let file = d.path().join("k");
        std::fs::write(&file, "key\n").unwrap();
        seerr(&s, &master, Some("ftp://seerr.local".into()), Some(file), 1);
        assert!(crate::setup_backend::stored_seerr(&s, &master).is_none());
        assert!(!settings(&s).done("env-seerr").unwrap());
    }

    #[test]
    fn anonymous_images_off_in_the_environment_is_copied_once_then_the_database_wins() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        let st = settings(&s);
        assert!(anonymous_images(&st, true, 1), "the default stays on");
        assert!(!anonymous_images(&st, false, 2), "off is copied");
        assert!(!st.get_bool(Key::ImagesAnonymous).unwrap());
        // The environment says on again: ignored, the database says off.
        assert!(!anonymous_images(&st, true, 3));
        // Someone sets the database value back: the environment (off) does not override it.
        st.set_bool(Key::ImagesAnonymous, true, 4).unwrap();
        assert!(anonymous_images(&st, false, 5));
    }
}
