//! Internet radio stations (OpenSubsonic): a list of names and addresses that administrators keep
//! for everybody. The app plays the address itself; the server never opens it.

use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use crate::{Core, Session};

const KEY: &str = "music.radio_stations";
/// Most stations of a server.
pub const STATIONS_MAX: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub id: Id,
    pub name: String,
    pub stream_url: String,
    pub home_page_url: Option<String>,
}

/// What an administrator enters.
#[derive(Debug, Clone, Default)]
pub struct StationEdit {
    pub name: String,
    pub stream_url: String,
    pub home_page_url: Option<String>,
}

fn web_address(field: &str, v: &str) -> Result<String> {
    let v = v.trim();
    let low = v.to_ascii_lowercase();
    let host = low
        .strip_prefix("http://")
        .or_else(|| low.strip_prefix("https://"));
    let plain = v.len() <= 2000 && !v.chars().any(|c| c.is_control() || c.is_whitespace());
    if !plain || host.is_none_or(|h| h.is_empty() || h.starts_with('/')) {
        return Err(EngineError::invalid(field, "must be a web address"));
    }
    Ok(v.to_owned())
}

impl StationEdit {
    fn checked(self, id: Id) -> Result<Station> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err(EngineError::invalid("name", "must have 1 to 200 letters"));
        }
        let home = self.home_page_url.filter(|h| !h.trim().is_empty());
        Ok(Station {
            id,
            name: name.to_owned(),
            stream_url: web_address("streamUrl", &self.stream_url)?,
            home_page_url: home.map(|h| web_address("homepageUrl", &h)).transpose()?,
        })
    }
}

impl Core {
    /// The stations by name.
    pub fn radio_stations(&self) -> Result<Vec<Station>> {
        let v = self.r().settings.get(KEY)?;
        let mut list: Vec<Station> = v
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        list.sort_by_key(|s| s.name.to_lowercase());
        Ok(list)
    }

    fn edit_stations(
        &self,
        s: &Session,
        f: impl FnOnce(&mut Vec<Station>) -> Result<()>,
    ) -> Result<()> {
        if !s.is_admin() {
            return Err(EngineError::Forbidden);
        }
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut list = self.radio_stations()?;
        f(&mut list)?;
        let v = serde_json::to_value(&list).map_err(|e| EngineError::Io(e.to_string()))?;
        self.r().settings.set(KEY, v, self.now())
    }

    pub fn add_radio_station(&self, s: &Session, edit: StationEdit) -> Result<()> {
        self.edit_stations(s, |list| {
            if list.len() >= STATIONS_MAX {
                return Err(EngineError::invalid("name", "too many stations"));
            }
            list.push(edit.checked(engine_auth::fresh_id())?);
            Ok(())
        })
    }

    pub fn update_radio_station(&self, s: &Session, id: Id, edit: StationEdit) -> Result<()> {
        self.edit_stations(s, |list| {
            let at = list.iter_mut().find(|x| x.id == id);
            *at.ok_or(EngineError::NotFound)? = edit.checked(id)?;
            Ok(())
        })
    }

    pub fn delete_radio_station(&self, s: &Session, id: Id) -> Result<()> {
        self.edit_stations(s, |list| {
            let had = list.len();
            list.retain(|x| x.id != id);
            if list.len() == had {
                return Err(EngineError::NotFound);
            }
            Ok(())
        })
    }
}
