use std::path::PathBuf;
use std::time::Duration;

/// The one error type of the engine (ARCHITECTURE.md 5). Adapters map it to a wire form
/// (`engine-api-jellyfin`: ProblemDetails / empty bodies; `/swiftly/v1`: `{code, message}`).
/// Nothing in the engine panics for a recoverable condition; a full disk is `DiskFull`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EngineError {
    #[error("not found")]
    NotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("not signed in")]
    Unauthenticated,
    /// A bad input. `message` is plain text for the dashboard.
    #[error("invalid {field}: {message}")]
    Invalid { field: String, message: String },
    /// Overloaded; try again after `retry_after`.
    #[error("busy, retry in {retry_after:?}")]
    Busy { retry_after: Duration },
    /// A library root or a file is not reachable.
    #[error("offline: {}", path.display())]
    Offline { path: PathBuf },
    /// An outside provider (TMDB, Radarr, ...) failed.
    #[error("external provider {provider} failed")]
    External { provider: String },
    #[error("io error: {0}")]
    Io(String),
    #[error("database error: {0}")]
    Db(String),
    /// `SQLITE_FULL` or `ENOSPC`.
    #[error("disk full")]
    DiskFull,
}

pub type Result<T> = std::result::Result<T, EngineError>;

impl EngineError {
    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        EngineError::Invalid {
            field: field.into(),
            message: message.into(),
        }
    }
}

impl From<std::io::Error> for EngineError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::StorageFull => EngineError::DiskFull,
            std::io::ErrorKind::NotFound => EngineError::NotFound,
            std::io::ErrorKind::PermissionDenied => EngineError::Forbidden,
            _ => EngineError::Io(e.to_string()),
        }
    }
}
