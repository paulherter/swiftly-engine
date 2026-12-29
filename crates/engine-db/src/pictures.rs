//! Profile pictures inside a backup file: one more table, which a database in use does not have.
//! The version of the database stays the same, and versions that know nothing of it ignore it.

use std::path::Path;

use engine_domain::{Id, Result};
use rusqlite::{Connection, OpenFlags, params};

use crate::Db;
use crate::sql::{DbResult, get_id, idb};

/// Puts the picture that `read` finds for each person into the backup `file`, one at a time. The
/// caller checks the file afterwards and throws it away on an error.
pub fn pack_pictures(file: &Path, mut read: impl FnMut(Id) -> Option<Vec<u8>>) -> Result<()> {
    let mut conn = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .db()?;
    // No journal file next to the backup.
    conn.execute_batch("PRAGMA journal_mode = MEMORY;").db()?;
    let tx = conn.transaction().db()?;
    tx.execute_batch(
        "DROP TABLE IF EXISTS backup_picture;
         CREATE TABLE backup_picture (user_id BLOB PRIMARY KEY, bytes BLOB NOT NULL) STRICT;",
    )
    .db()?;
    let people: Vec<Id> = {
        let mut stmt = tx.prepare("SELECT id FROM user ORDER BY rowid").db()?;
        let ids = stmt.query_map([], |r| get_id(r, 0)).db()?;
        ids.collect::<rusqlite::Result<_>>().db()?
    };
    for id in people {
        if let Some(bytes) = read(id) {
            tx.execute(
                "INSERT INTO backup_picture(user_id, bytes) VALUES (?1, ?2)",
                params![idb(&id), bytes],
            )
            .db()?;
        }
    }
    tx.commit().db()
}

impl Db {
    /// After a restore: hands the pictures (at most `max` bytes each) of the people in this
    /// database to `put` and drops the table. When `put` fails the table stays for the next try.
    pub fn take_pictures(
        &self,
        max: usize,
        mut put: impl FnMut(Id, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let found = self.read_blocking(|c| {
            let there: bool = c
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'backup_picture')",
                    [],
                    |r| r.get(0),
                )
                .db()?;
            if !there {
                return Ok(false);
            }
            let mut stmt = c
                .prepare(
                    "SELECT u.id, p.bytes FROM backup_picture p JOIN user u ON u.id = p.user_id
                     WHERE typeof(p.bytes) = 'blob' AND length(p.bytes) <= ?1",
                )
                .db()?;
            let mut rows = stmt.query([i64::try_from(max).unwrap_or(i64::MAX)]).db()?;
            while let Some(r) = rows.next().db()? {
                let bytes: Vec<u8> = r.get(1).db()?;
                put(get_id(r, 0).db()?, &bytes)?;
            }
            Ok(true)
        })?;
        if found {
            self.writer_exec("DROP TABLE backup_picture;")?;
        }
        Ok(())
    }
}
