//! An optional real Seerr next to the engine. Its address and key live in the settings (sealed key);
//! `SWIFTLY_SEERR_URL` plus `SWIFTLY_SEERR_KEY_FILE` (a file with the key on its first line, mode
//! 600 or a Docker secret) are copied there once at the first start (`env_import::seerr`). The key
//! is never read from engine.toml and never logged.

use std::path::Path;
use std::sync::Arc;

use engine_api_seerr::Upstream;
use engine_db::Store;

/// The first line of the key file, trimmed.
pub(crate) fn read_key(path: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(path)
            && m.permissions().mode() & 0o077 != 0
        {
            tracing::warn!(file = %path.display(), "Seerr key file is readable by others; use mode 600");
        }
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("can not be read ({})", e.kind()))?;
    let line = text.lines().next().map(str::trim).unwrap_or("");
    if line.is_empty() {
        return Err("is empty".into());
    }
    Ok(line.to_owned())
}

/// The Seerr link saved in the settings (by the setup wizard, or copied once from the environment
/// by `env_import::seerr`). The environment itself is not read here any more.
pub fn upstream(store: &Store, master: &[u8]) -> Option<Arc<Upstream>> {
    let (url, key) = crate::setup_backend::stored_seerr(store, master)?;
    match Upstream::new(&url, &key, Arc::new(store.clone()), Arc::new(super::now_ms)) {
        Ok(up) => {
            tracing::info!("Seerr proxy is on");
            Some(Arc::new(up))
        }
        Err(e) => {
            tracing::warn!(
                "The saved Seerr link is not usable: {e}. The built-in requests stay on."
            );
            None
        }
    }
}
