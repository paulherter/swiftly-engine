//! The switch of the loudness night job (default on): see
//! `engine_domain::loudness` and `engine-server/src/loudness.rs`.

use engine_domain::Result;

use crate::Core;
use crate::session::Session;
use crate::settings::Key;

impl Core {
    /// Whether the night job may measure tracks without ReplayGain (an unreadable value is off).
    pub fn music_loudness_enabled(&self) -> bool {
        self.settings()
            .get_bool(Key::MusicLoudness)
            .unwrap_or(false)
    }

    /// Administrators only; logged.
    pub fn set_music_loudness(&self, s: &Session, on: bool) -> Result<bool> {
        self.require_admin(s)?;
        self.settings()
            .set_bool(Key::MusicLoudness, on, self.now())?;
        self.audit(s, "music-loudness", &on);
        Ok(on)
    }
}
