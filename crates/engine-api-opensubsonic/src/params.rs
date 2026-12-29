//! Request parameters (query string and, for POST, the form body) and the error type of the API.

use engine_domain::{EngineError, Id};

/// Parameters in the order sent; a name may repeat (`songId`, `id`).
#[derive(Debug, Default)]
pub struct Params(Vec<(String, String)>);

impl Params {
    pub fn from_query(query: &str) -> Params {
        let mut p = Params::default();
        p.add_form(query);
        p
    }

    pub fn add_form(&mut self, text: &str) {
        if let Ok(pairs) = serde_urlencoded::from_str::<Vec<(String, String)>>(text) {
            self.0.extend(pairs);
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn all(&self, key: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn req(&self, key: &str) -> Result<&str, Fail> {
        self.get(key)
            .ok_or_else(|| Fail::new(10, format!("Required parameter is missing: {key}")))
    }

    pub fn u32(&self, key: &str) -> Result<Option<u32>, Fail> {
        match self.get(key).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => v
                .parse::<u32>()
                .map(Some)
                .map_err(|_| Fail::new(10, format!("Parameter {key} must be a number"))),
        }
    }

    pub fn i64(&self, key: &str) -> Result<Option<i64>, Fail> {
        match self.get(key).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => v
                .parse::<i64>()
                .map(Some)
                .map_err(|_| Fail::new(10, format!("Parameter {key} must be a number"))),
        }
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some(v) => matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
            None => default,
        }
    }

    /// An item id. An id that is not one of ours is simply not found.
    pub fn id(&self, key: &str) -> Result<Id, Fail> {
        parse_id(self.req(key)?)
    }

    pub fn ids(&self, key: &str) -> Result<Vec<Id>, Fail> {
        self.all(key).into_iter().map(parse_id).collect()
    }
}

pub fn parse_id(text: &str) -> Result<Id, Fail> {
    Id::from_hex(text).map_err(|_| Fail::not_found())
}

/// A Subsonic error: the code and message of the `<error>` element.
#[derive(Debug)]
pub struct Fail {
    pub code: u32,
    pub message: String,
}

impl Fail {
    pub fn new(code: u32, message: impl Into<String>) -> Fail {
        Fail {
            code,
            message: message.into(),
        }
    }

    pub fn not_found() -> Fail {
        Fail::new(70, "The requested data was not found")
    }
}

impl From<EngineError> for Fail {
    fn from(e: EngineError) -> Fail {
        match e {
            EngineError::NotFound => Fail::not_found(),
            EngineError::Unauthenticated => Fail::new(40, "Wrong username or password"),
            EngineError::Forbidden | EngineError::Denied(_) | EngineError::Refused { .. } => {
                Fail::new(50, "User is not authorized for the given operation")
            }
            EngineError::Invalid { field, message } => {
                Fail::new(10, format!("Invalid {field}: {message}"))
            }
            EngineError::Busy { .. } | EngineError::Overloaded { .. } => {
                Fail::new(0, "Too many attempts, try again in a moment")
            }
            other => {
                tracing::warn!(error = %other, "opensubsonic request failed");
                Fail::new(0, "The server could not answer this request")
            }
        }
    }
}
