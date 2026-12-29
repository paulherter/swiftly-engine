//! The requests ("Anfragen") switch: an admin can turn requests off for everybody. Off, or
//! nothing that could answer (see [`Missing`]), means the apps show nothing about requests. While
//! they are off the request routes answer "not found" like a server without them.
//!
//! One stored value, `requests.source`: Seerr, Swiftly Wish or off. "Off" is a choice of that
//! value, not a second switch; the way back to Seerr is always open.

use engine_domain::Result;

use crate::settings::Key;
use crate::{Core, Session};

/// The retired second switch; read once by [`Core::init_requests_source`].
const OLD_ENABLED: &str = "requests.enabled";

/// Who answers requests (`requests.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSource {
    /// A real Seerr answers; the engine proxies to it.
    Seerr,
    /// The built-in requests (Radarr / Sonarr) answer.
    Builtin,
    /// Requests are off for everybody.
    Off,
}

impl RequestSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestSource::Seerr => "seerr",
            RequestSource::Builtin => "builtin",
            RequestSource::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "seerr" => Some(RequestSource::Seerr),
            "builtin" => Some(RequestSource::Builtin),
            "off" => Some(RequestSource::Off),
            _ => None,
        }
    }
}

/// What the chosen source still lacks, in the order an admin sets it up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// Seerr is chosen, but none is usable.
    Seerr,
    /// Neither a Radarr nor a Sonarr is connected.
    Arr,
    /// Only a Sonarr: shows work, a film waits for a Radarr.
    Radarr,
    /// Only a Radarr: films work, a show waits for a Sonarr.
    Sonarr,
    /// The server runs without any TMDB key, so nothing can be searched.
    Search,
}

impl Missing {
    /// Nobody can request anything without it.
    pub fn blocks(self) -> bool {
        !matches!(self, Missing::Radarr | Missing::Sonarr)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Missing::Seerr => "seerr",
            Missing::Arr => "arr",
            Missing::Radarr => "radarr",
            Missing::Sonarr => "sonarr",
            Missing::Search => "tmdb",
        }
    }
}

/// What the admin page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestsView {
    /// Who answers right now (a chosen source, else what is connected).
    pub source: RequestSource,
    /// The admin's switch (default on).
    pub enabled: bool,
    /// A Seerr, a Radarr or a Sonarr is saved.
    pub connected: bool,
    /// What the source lacks; empty while requests are off.
    pub missing: Vec<Missing>,
}

impl RequestsView {
    /// What the apps read: switch on, and searching and requesting can work.
    pub fn effective(&self) -> bool {
        self.enabled && !self.missing.iter().any(|m| m.blocks())
    }
}

/// What the built-in requests have to work with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnParts {
    pub radarr: bool,
    pub sonarr: bool,
    /// The running server has a TMDB key. Whether TMDB answers right now does not matter here: an
    /// outage must not take the requests away.
    pub search: bool,
}

/// What a request backend can be: the three ways requests get connected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sources {
    /// A Seerr address is saved (wizard / settings).
    pub seerr_setting: bool,
    /// A Seerr proxy is on (`SWIFTLY_SEERR_URL` + key file, or the saved link in use).
    pub seerr_proxy: bool,
    pub own: OwnParts,
}

/// Who answers the request routes of the Swiftly API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestBackend {
    /// A Seerr is connected and its proxy is on: Seerr holds every request.
    Seerr,
    /// No Seerr: the built-in request service (Radarr / Sonarr) answers.
    BuiltIn,
}

impl Sources {
    /// The one decision, for every request route of every API: Seerr when its proxy is on.
    pub fn backend(&self) -> RequestBackend {
        if self.seerr_proxy {
            RequestBackend::Seerr
        } else {
            RequestBackend::BuiltIn
        }
    }

    pub fn connected(&self) -> bool {
        self.seerr_setting || self.seerr_proxy || self.own.radarr || self.own.sonarr
    }
}

impl Core {
    /// The source the admin chose; `None` = never chosen (then a connected Seerr answers).
    pub fn requests_source_chosen(&self) -> Option<RequestSource> {
        self.settings()
            .get_string(Key::RequestsSource)
            .ok()
            .and_then(|v| RequestSource::parse(&v))
    }

    /// Whether the Seerr proxy may be built: not when the admin chose the built-in service or off.
    pub fn seerr_proxy_allowed(&self) -> bool {
        matches!(
            self.requests_source_chosen(),
            None | Some(RequestSource::Seerr)
        ) && self.requests_switch_on()
    }

    /// Administrators only; logged. `None` forgets the choice (back to automatic). Whoever calls
    /// it rebuilds the Seerr link afterwards (see `engine_api_seerr::SeerrLink::rebuild`).
    pub fn set_requests_source(&self, s: &Session, source: Option<RequestSource>) -> Result<()> {
        self.require_admin(s)?;
        let st = self.settings();
        match source {
            Some(v) => st.set_string(Key::RequestsSource, v.as_str(), self.now())?,
            None => st.reset(Key::RequestsSource)?,
        }
        self.audit(
            s,
            "requests",
            &("source", source.map(RequestSource::as_str)),
        );
        Ok(())
    }

    /// Call once at start. Older databases kept an extra switch `requests.enabled`: when it was off,
    /// the one value becomes "off"; the old row is removed (so a start never reads it again).
    /// Returns whether a row was found.
    pub fn init_requests_source(&self) -> Result<bool> {
        let repo = &self.r().settings;
        let Some(old) = repo.get(OLD_ENABLED)? else {
            return Ok(false);
        };
        if old.as_bool() == Some(false) {
            self.settings().set_string(
                Key::RequestsSource,
                RequestSource::Off.as_str(),
                self.now(),
            )?;
        }
        repo.remove(OLD_ENABLED)?;
        Ok(true)
    }

    pub fn seerr_connected(&self) -> bool {
        self.settings()
            .get_string(Key::SeerrUrl)
            .map(|u| !u.trim().is_empty())
            .unwrap_or(false)
    }

    /// The sources this core knows itself; the caller adds the proxy and the parts of the built-in
    /// requests, which live in the requests service and the server crate.
    pub fn request_sources(&self, seerr_proxy: bool, own: OwnParts) -> Sources {
        Sources {
            seerr_setting: self.seerr_connected(),
            seerr_proxy,
            own,
        }
    }

    /// "Not off" (default on). The request routes follow this one. A failing read counts as off.
    pub fn requests_switch_on(&self) -> bool {
        self.settings()
            .get_string(Key::RequestsSource)
            .is_ok_and(|v| RequestSource::parse(&v) != Some(RequestSource::Off))
    }

    /// Are requests visible and usable right now? A failing read counts as off.
    pub fn requests_enabled(&self, src: Sources) -> bool {
        self.requests_switch_on() && !self.requests_missing(src).iter().any(|m| m.blocks())
    }

    /// What the source that answers still lacks. Nothing while requests are off.
    pub fn requests_missing(&self, src: Sources) -> Vec<Missing> {
        if src.seerr_proxy {
            return Vec::new();
        }
        match self.requests_source(src) {
            RequestSource::Off => Vec::new(),
            RequestSource::Seerr => vec![Missing::Seerr],
            RequestSource::Builtin => {
                let arr = match (src.own.radarr, src.own.sonarr) {
                    (false, false) => Some(Missing::Arr),
                    (false, true) => Some(Missing::Radarr),
                    (true, false) => Some(Missing::Sonarr),
                    (true, true) => None,
                };
                let search = (!src.own.search).then_some(Missing::Search);
                arr.into_iter().chain(search).collect()
            }
        }
    }

    /// Who answers requests right now (a chosen source, else what is connected); `Off` while the
    /// admin's switch is off. Public: `GET /system` tells apps which shapes to expect.
    pub fn requests_source(&self, src: Sources) -> RequestSource {
        if !self.requests_switch_on() {
            return RequestSource::Off;
        }
        match self.requests_source_chosen() {
            Some(v) => v,
            None if src.seerr_proxy => RequestSource::Seerr,
            None => RequestSource::Builtin,
        }
    }

    /// Administrators only.
    pub fn requests_view(&self, s: &Session, src: Sources) -> Result<RequestsView> {
        self.require_admin(s)?;
        let enabled = self.requests_switch_on();
        let source = if enabled {
            self.requests_source(src)
        } else {
            RequestSource::Off
        };
        Ok(RequestsView {
            source,
            enabled,
            connected: src.connected(),
            missing: self.requests_missing(src),
        })
    }

    /// Administrators only; logged.
    pub fn set_requests_enabled(
        &self,
        s: &Session,
        on: bool,
        src: Sources,
    ) -> Result<RequestsView> {
        self.require_admin(s)?;
        // Off is the choice "off"; on again forgets it (a connected Seerr answers, else Swiftly
        // Wish) unless a source is chosen, which stays.
        if !on {
            self.settings().set_string(
                Key::RequestsSource,
                RequestSource::Off.as_str(),
                self.now(),
            )?;
        } else if self.requests_source_chosen() == Some(RequestSource::Off) {
            self.settings().reset(Key::RequestsSource)?;
        }
        self.audit(s, "requests", &("enabled", on));
        self.requests_view(s, src)
    }
}

#[cfg(test)]
mod tests {
    use super::{OwnParts, Sources};

    const RADARR: OwnParts = OwnParts {
        radarr: true,
        sonarr: false,
        search: false,
    };

    #[test]
    fn seerr_answers_whenever_its_proxy_is_on() {
        use super::RequestBackend::{BuiltIn, Seerr};
        assert_eq!(Sources::default().backend(), BuiltIn);
        let arr = Sources {
            own: RADARR,
            ..Default::default()
        };
        assert_eq!(arr.backend(), BuiltIn);
        let both = Sources {
            own: RADARR,
            seerr_proxy: true,
            ..Default::default()
        };
        assert_eq!(both.backend(), Seerr);
    }

    #[test]
    fn each_source_alone_connects_and_none_does_not() {
        assert!(!Sources::default().connected());
        assert!(
            Sources {
                seerr_setting: true,
                ..Default::default()
            }
            .connected()
        );
        assert!(
            Sources {
                seerr_proxy: true,
                ..Default::default()
            }
            .connected()
        );
        assert!(
            Sources {
                own: RADARR,
                ..Default::default()
            }
            .connected()
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod merged_tests {
    use super::*;
    use crate::{CoreConfig, Repos};
    use engine_domain::SettingRepo;
    use engine_testkit::FakeRepos;
    use serde_json::json;

    fn core() -> (FakeRepos, Core) {
        let f = FakeRepos::new();
        let c = Core::new(
            Repos::from_one(f.clone()),
            CoreConfig {
                server_id: engine_domain::Id::from_bytes([1; 16]),
                server_name: "t".into(),
                quick_connect_enabled: true,
            },
        );
        (f, c)
    }

    /// An old database with the second switch off becomes the one value "off"; one with it on is
    /// left alone; the old row is gone either way and a second start changes nothing.
    #[test]
    fn the_old_requests_switch_folds_into_the_one_value() {
        let (f, c) = core();
        assert!(c.requests_switch_on(), "default: on");
        SettingRepo::set(&f, "requests.enabled", json!(false), 1).unwrap();
        SettingRepo::set(&f, "requests.source", json!("seerr"), 1).unwrap();
        assert!(c.init_requests_source().unwrap());
        assert!(!c.requests_switch_on());
        assert_eq!(c.requests_source_chosen(), Some(RequestSource::Off));
        assert_eq!(SettingRepo::get(&f, "requests.enabled").unwrap(), None);
        assert!(!c.init_requests_source().unwrap(), "only once");

        let (f, c) = core();
        SettingRepo::set(&f, "requests.enabled", json!(true), 1).unwrap();
        SettingRepo::set(&f, "requests.source", json!("builtin"), 1).unwrap();
        assert!(c.init_requests_source().unwrap());
        assert!(c.requests_switch_on());
        assert_eq!(c.requests_source_chosen(), Some(RequestSource::Builtin));
    }

    /// Requests are on only when somebody can search and request; one missing half does not turn
    /// the other one off.
    #[test]
    fn requests_are_on_only_when_they_can_work_and_what_is_missing_has_a_name() {
        use Missing::{Arr, Radarr, Search, Seerr, Sonarr};
        let (_f, c) = core();
        let own = |radarr, sonarr, search| Sources {
            own: OwnParts {
                radarr,
                sonarr,
                search,
            },
            ..Default::default()
        };
        for (src, missing, on) in [
            (own(false, false, false), vec![Arr, Search], false),
            (own(false, false, true), vec![Arr], false),
            (own(true, true, false), vec![Search], false),
            (own(true, false, true), vec![Sonarr], true),
            (own(false, true, true), vec![Radarr], true),
            (own(true, true, true), vec![], true),
        ] {
            assert_eq!(c.requests_missing(src), missing, "{src:?}");
            assert_eq!(c.requests_enabled(src), on, "{src:?}");
        }
        // A saved Seerr address that nobody uses is not a source.
        let address = Sources {
            seerr_setting: true,
            ..Default::default()
        };
        assert!(!c.requests_enabled(address));
        let proxy = Sources {
            seerr_proxy: true,
            ..Default::default()
        };
        assert!(c.requests_missing(proxy).is_empty());
        assert!(c.requests_enabled(proxy), "Seerr has its own search");

        let set = |v: RequestSource| {
            c.settings()
                .set_string(Key::RequestsSource, v.as_str(), 1)
                .unwrap();
        };
        // Seerr chosen but not usable: the apps would wait for its answers.
        set(RequestSource::Seerr);
        assert_eq!(c.requests_missing(own(true, true, true)), [Seerr]);
        assert!(!c.requests_enabled(own(true, true, true)));
        set(RequestSource::Off);
        assert!(c.requests_missing(own(false, false, false)).is_empty());
        assert!(!c.requests_enabled(own(true, true, true)));
    }

    /// Seerr and Swiftly Wish stay choosable both ways, also after "off"; nothing locks a way.
    #[test]
    fn seerr_wish_and_off_stay_choosable_in_every_order() {
        let (_f, c) = core();
        let st = c.settings();
        let order = [
            RequestSource::Seerr,
            RequestSource::Builtin,
            RequestSource::Seerr,
            RequestSource::Off,
            RequestSource::Seerr,
            RequestSource::Off,
            RequestSource::Builtin,
            RequestSource::Seerr,
        ];
        for want in order {
            st.set_string(Key::RequestsSource, want.as_str(), 1)
                .unwrap();
            assert_eq!(c.requests_source_chosen(), Some(want));
            assert_eq!(c.requests_switch_on(), want != RequestSource::Off);
            assert_eq!(c.seerr_proxy_allowed(), want == RequestSource::Seerr);
        }
    }
}
