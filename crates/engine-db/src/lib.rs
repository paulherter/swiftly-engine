//! SQLite implementation of the `engine-domain` repository traits.
//!
//! * [`Db`]: one writer thread (`write_blocking(|tx| ..)`), a pool of `query_only` readers,
//!   migrations with a `pre-<version>.db` backup, `VACUUM INTO` backups.
//! * [`Store`]: every repo trait plus `SyncRepo` over a `Db`.
//! * [`sync::Tx`]: the write transaction; repo writes register what they touched, the writer
//!   hands out `rev`s from one global sequence right before the commit.
//! * [`query`]: `ItemQuery` to SQL, the only module with dynamic SQL.
//!
//! `rusqlite` appears only in this crate.

mod db;
pub mod ids;
mod pictures;
pub mod query;
pub mod repo;
pub mod sql;
mod store;
pub mod sync;

pub use db::{
    Db, DbOptions, DbStats, WRITER_QUEUE, backup_file, check_file, read_statements, schema_version,
};
pub use pictures::pack_pictures;
pub use store::Store;
