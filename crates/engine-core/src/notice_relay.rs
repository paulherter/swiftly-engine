//! The admin's switch for Wish notices on phones whose app is closed (they go through a relay).

use engine_domain::Result;

use crate::Core;
use crate::session::Session;
use crate::settings::Key;

impl Core {
    /// `(switched on, own address)`; an empty address means Swiftly's own relay.
    pub fn notice_relay(&self) -> Result<(bool, String)> {
        let s = self.settings();
        Ok((
            s.get_bool(Key::NotifyRelayEnabled)?,
            s.get_string(Key::NotifyRelayUrl)?,
        ))
    }

    /// Administrators only; logged. The caller checked the address.
    pub fn set_notice_relay(&self, s: &Session, on: Option<bool>, url: Option<&str>) -> Result<()> {
        self.require_admin(s)?;
        if let Some(url) = url {
            self.settings()
                .set_string(Key::NotifyRelayUrl, url, self.now())?;
        }
        if let Some(on) = on {
            self.settings()
                .set_bool(Key::NotifyRelayEnabled, on, self.now())?;
        }
        self.audit(s, "notice-relay", &(on, url));
        Ok(())
    }
}
