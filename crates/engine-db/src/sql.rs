//! Small helpers around rusqlite: error mapping and id/enum column conversion.

use std::str::FromStr;
use std::time::Duration;

use engine_domain::{EngineError, Id, Result};
use rusqlite::ErrorCode;
use rusqlite::types::Type;

/// Maps a SQLite error onto the engine error (ARCHITECTURE.md 5): BUSY/LOCKED to `Busy`, FULL to
/// `DiskFull`, a missing row to `NotFound`, everything else to `Db`.
pub fn map_sql(e: rusqlite::Error) -> EngineError {
    match &e {
        rusqlite::Error::SqliteFailure(f, _) => match f.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                tracing::warn!(error = %e, "database busy");
                EngineError::Busy {
                    retry_after: Duration::from_secs(1),
                }
            }
            ErrorCode::DiskFull => EngineError::DiskFull,
            _ => EngineError::Db(e.to_string()),
        },
        rusqlite::Error::QueryReturnedNoRows => EngineError::NotFound,
        _ => EngineError::Db(e.to_string()),
    }
}

/// `.db()` turns a rusqlite result into an engine result.
pub trait DbResult<T> {
    fn db(self) -> Result<T>;
}

impl<T> DbResult<T> for std::result::Result<T, rusqlite::Error> {
    fn db(self) -> Result<T> {
        self.map_err(map_sql)
    }
}

/// An id as a bindable value.
pub fn idb(id: &Id) -> &[u8] {
    id.as_bytes().as_slice()
}

fn bad(idx: usize, ty: Type, msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        idx,
        ty,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
    )
}

pub fn get_id(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Id> {
    let v: Vec<u8> = row.get(idx)?;
    let bytes: [u8; 16] = v
        .as_slice()
        .try_into()
        .map_err(|_| bad(idx, Type::Blob, format!("id of {} bytes", v.len())))?;
    Ok(Id::from_bytes(bytes))
}

pub fn get_opt_id(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<Id>> {
    let v: Option<Vec<u8>> = row.get(idx)?;
    match v {
        None => Ok(None),
        Some(v) => {
            let bytes: [u8; 16] = v
                .as_slice()
                .try_into()
                .map_err(|_| bad(idx, Type::Blob, format!("id of {} bytes", v.len())))?;
            Ok(Some(Id::from_bytes(bytes)))
        }
    }
}

/// Parses a text column into a text enum (`ItemKind`, `FileKind`, ...).
pub fn get_enum<E: FromStr<Err = String>>(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<E> {
    let s: String = row.get(idx)?;
    s.parse::<E>().map_err(|m| bad(idx, Type::Text, m))
}

pub fn get_json<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<T> {
    let s: String = row.get(idx)?;
    serde_json::from_str(&s).map_err(|e| bad(idx, Type::Text, e.to_string()))
}

pub fn to_json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| EngineError::Db(e.to_string()))
}

/// Unix ms now.
pub fn system_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `u64` columns are stored as SQLite INTs (i64); sizes and inodes beyond i64 are not real.
pub fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}
