//! Sync revisions (ARCHITECTURE.md 2.7a): the `Tx` of a writer transaction collects a `Touch`
//! set; before the commit every touched row gets the next `seq`, `sync_state.seq` moves in the
//! same transaction, hard deletes write tombstones. `SyncRepo` reads them back as deltas.

use std::collections::{BTreeSet, HashSet};

use engine_domain::{
    EngineError, Id, Result, SyncBatch, SyncChange, SyncPos, SyncRepo, UserItemData,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::Store;
use crate::repo::item::{item_ids_with_key, load_items};
use crate::repo::library::library_by_id;
use crate::repo::user::policy_of;
use crate::repo::userdata::row_to_data;
use crate::sql::{DbResult, get_id, idb, to_i64};

/// What a writer transaction changed: ids whose `rev` must move.
#[derive(Default)]
struct Touch {
    items: BTreeSet<Id>,
    libraries: BTreeSet<Id>,
    user_data: BTreeSet<(Id, String)>,
    tombstones: Vec<(&'static str, Id, Option<Id>)>,
    /// Raise `seq` without touching a row (a redirect was added).
    bump: bool,
}

/// A write transaction plus its touch set. Every repo write method goes through this.
pub struct Tx<'a> {
    tx: Transaction<'a>,
    touch: Touch,
    now: i64,
}

impl<'a> Tx<'a> {
    pub(crate) fn new(tx: Transaction<'a>, now: i64) -> Self {
        Tx {
            tx,
            touch: Touch::default(),
            now,
        }
    }

    /// The connection of the transaction (statements run inside it).
    pub fn conn(&self) -> &Connection {
        &self.tx
    }

    /// The clock of this transaction (Unix ms).
    pub fn now(&self) -> i64 {
        self.now
    }

    /// The item gets a new `rev` (its ancestors too, at flush time: a child came, went or changed).
    pub fn touch_item(&mut self, id: Id) {
        self.touch.items.insert(id);
    }

    /// The item that owns this file is touched.
    pub fn touch_file(&mut self, file: Id) -> Result<()> {
        let owner: Option<Option<Vec<u8>>> = self
            .tx
            .query_row(
                "SELECT item_id FROM file WHERE id = ?1",
                [idb(&file)],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
            .db()?;
        if let Some(Some(bytes)) = owner
            && let Ok(arr) = <[u8; 16]>::try_from(bytes.as_slice())
        {
            self.touch.items.insert(Id::from_bytes(arr));
        }
        Ok(())
    }

    pub fn touch_library(&mut self, id: Id) {
        self.touch.libraries.insert(id);
    }

    pub fn touch_user_data(&mut self, user: Id, content_key: &str) {
        self.touch.user_data.insert((user, content_key.to_owned()));
    }

    /// Raises `seq` although no synced row changed.
    pub fn bump(&mut self) {
        self.touch.bump = true;
    }

    /// A hard-deleted item: a tombstone with its own `seq` (its parent must be touched by the caller).
    pub fn tombstone_item(&mut self, id: Id, library: Id) {
        self.touch.items.remove(&id);
        self.touch.tombstones.push(("item", id, Some(library)));
    }

    pub fn tombstone_library(&mut self, id: Id) {
        self.touch.libraries.remove(&id);
        self.touch.tombstones.push(("library", id, None));
    }

    /// Assigns the revisions; returns the new head. Called by the writer right before commit.
    pub(crate) fn flush(&mut self, seq: &mut u64) -> Result<u64> {
        let t = std::mem::take(&mut self.touch);
        if t.items.is_empty()
            && t.libraries.is_empty()
            && t.user_data.is_empty()
            && t.tombstones.is_empty()
            && !t.bump
        {
            return Ok(*seq);
        }
        // Ancestors of touched items (season and series change when an episode comes or goes).
        let mut items: BTreeSet<Id> = BTreeSet::new();
        {
            let mut parent = self
                .tx
                .prepare_cached("SELECT parent_id FROM item WHERE id = ?1")
                .db()?;
            for start in &t.items {
                let mut current = Some(*start);
                for _ in 0..8 {
                    let Some(id) = current else { break };
                    let row: Option<Option<Vec<u8>>> = parent
                        .query_row([idb(&id)], |r| r.get(0))
                        .map(Some)
                        .or_else(|e| match e {
                            rusqlite::Error::QueryReturnedNoRows => Ok(None),
                            other => Err(other),
                        })
                        .db()?;
                    let Some(next) = row else { break };
                    items.insert(id);
                    current = next
                        .and_then(|b| <[u8; 16]>::try_from(b.as_slice()).ok())
                        .map(Id::from_bytes);
                }
            }
        }
        {
            let mut set_item = self
                .tx
                .prepare_cached("UPDATE item SET rev = ?1 WHERE id = ?2")
                .db()?;
            for id in &items {
                *seq += 1;
                set_item.execute(params![to_i64(*seq), idb(id)]).db()?;
            }
            let mut set_lib = self
                .tx
                .prepare_cached("UPDATE library SET rev = ?1 WHERE id = ?2")
                .db()?;
            for id in &t.libraries {
                *seq += 1;
                set_lib.execute(params![to_i64(*seq), idb(id)]).db()?;
            }
            let mut set_data = self
                .tx
                .prepare_cached(
                    "UPDATE user_item_data SET rev = ?1 WHERE user_id = ?2 AND content_key = ?3",
                )
                .db()?;
            for (user, key) in &t.user_data {
                *seq += 1;
                set_data
                    .execute(params![to_i64(*seq), idb(user), key])
                    .db()?;
            }
            let mut tomb = self
                .tx
                .prepare_cached(
                    "INSERT INTO sync_tombstone(seq, entity, id, library_id, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .db()?;
            for (entity, id, library) in &t.tombstones {
                *seq += 1;
                tomb.execute(params![
                    to_i64(*seq),
                    entity,
                    idb(id),
                    library.as_ref().map(idb),
                    self.now
                ])
                .db()?;
            }
        }
        if t.bump {
            *seq += 1;
        }
        self.tx
            .execute("UPDATE sync_state SET seq = ?1", [to_i64(*seq)])
            .db()?;
        Ok(*seq)
    }

    pub(crate) fn commit(self) -> Result<()> {
        self.tx.commit().db()
    }
}

fn generation_u64(conn: &Connection) -> Result<(u64, u64, u64)> {
    let (g, seq, horizon): (Vec<u8>, i64, i64) = conn
        .query_row(
            "SELECT generation, seq, horizon FROM sync_state WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .db()?;
    let arr: [u8; 8] = g
        .as_slice()
        .try_into()
        .map_err(|_| EngineError::Db("sync_state.generation is not 8 bytes".into()))?;
    Ok((
        u64::from_be_bytes(arr),
        u64::try_from(seq).unwrap_or(0),
        u64::try_from(horizon).unwrap_or(0),
    ))
}

/// Did this database give the position out? One from an earlier start is good up to where the next start
/// began; past that it comes from a database that was replaced by an older copy.
fn is_ours(conn: &Connection, p: SyncPos, generation: u64, head: u64) -> Result<bool> {
    if p.generation == generation {
        return Ok(p.seq <= head);
    }
    let end: Option<i64> = conn
        .query_row(
            "SELECT (SELECT min(n.from_seq) FROM sync_run n WHERE n.id > r.id) \
             FROM sync_run r WHERE r.generation = ?1",
            [p.generation.to_be_bytes().as_slice()],
            |r| r.get(0),
        )
        .optional()
        .db()?
        .flatten();
    Ok(end.is_some_and(|end| p.seq <= u64::try_from(end).unwrap_or(0)))
}

fn user_epoch(conn: &Connection, user: Id) -> Result<u32> {
    let e: i64 = conn
        .query_row(
            "SELECT sync_epoch FROM user WHERE id = ?1",
            [idb(&user)],
            |r| r.get(0),
        )
        .db()?;
    Ok(u32::try_from(e).unwrap_or(0))
}

impl SyncRepo for Store {
    fn position(&self, user: Id) -> Result<SyncPos> {
        self.db.read_blocking(|c| {
            let (generation, seq, _) = generation_u64(c)?;
            Ok(SyncPos {
                generation,
                epoch: user_epoch(c, user)?,
                seq,
            })
        })
    }

    fn changes(&self, user: Id, since: Option<SyncPos>, limit: u32) -> Result<SyncBatch> {
        self.db.read_blocking(|c| changes(c, user, since, limit))
    }
}

/// Largest page a client can ask for.
pub const MAX_SYNC_LIMIT: u32 = 1000;

/// One entry before the cut.
struct Entry {
    seq: u64,
    change: SyncChange,
}

/// A source that returned a full page is complete only up to its last seq.
fn note_source(ceiling: &mut u64, last: Option<u64>, len: usize, limit: i64) {
    if i64::try_from(len).unwrap_or(0) >= limit
        && let Some(last) = last
    {
        *ceiling = (*ceiling).min(last);
    }
}

fn changes(c: &Connection, user: Id, since: Option<SyncPos>, limit: u32) -> Result<SyncBatch> {
    let policy = policy_of(c, user)?;
    let (generation, head, horizon) = generation_u64(c)?;
    let epoch = user_epoch(c, user)?;
    if let Some(p) = since
        && (p.epoch != epoch || p.seq < horizon || !is_ours(c, p, generation, head)?)
    {
        return Err(EngineError::CursorExpired);
    }
    let first = since.is_none();
    let from = to_i64(since.map_or(0, |p| p.seq));
    let from_u = since.map_or(0, |p| p.seq);
    let n = i64::from(limit.clamp(1, MAX_SYNC_LIMIT));
    let mut entries: Vec<Entry> = Vec::new();
    let mut ceiling = u64::MAX;

    // Libraries.
    {
        let mut stmt = c
            .prepare_cached("SELECT id, rev FROM library WHERE rev > ?1 ORDER BY rev LIMIT ?2")
            .db()?;
        let pairs: Vec<(Id, u64)> = stmt
            .query_map(params![from, n], |r| {
                let rev: i64 = r.get(1)?;
                Ok((get_id(r, 0)?, u64::try_from(rev).unwrap_or(0)))
            })
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        note_source(&mut ceiling, pairs.last().map(|p| p.1), pairs.len(), n);
        let ids: Vec<Id> = pairs.iter().map(|p| p.0).collect();
        for id in ids {
            let lib = library_by_id(c, id)?;
            if policy.can_see_library(lib.id) {
                entries.push(Entry {
                    seq: lib.rev,
                    change: SyncChange::Library(lib),
                });
            }
        }
    }
    // Items (with the user data of the same content key riding along).
    {
        let mut stmt = c
            .prepare_cached("SELECT id, rev FROM item WHERE rev > ?1 ORDER BY rev LIMIT ?2")
            .db()?;
        let pairs: Vec<(Id, u64)> = stmt
            .query_map(params![from, n], |r| {
                let rev: i64 = r.get(1)?;
                Ok((get_id(r, 0)?, u64::try_from(rev).unwrap_or(0)))
            })
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        note_source(&mut ceiling, pairs.last().map(|p| p.1), pairs.len(), n);
        let ids: Vec<Id> = pairs.iter().map(|p| p.0).collect();
        for row in load_items(c, &ids)? {
            if sees(c, &policy, &row) && row.missing_since.is_none() {
                let seq = row.rev;
                if let Some(data) = crate::repo::userdata::get(c, user, &row.content_key)? {
                    entries.push(Entry {
                        seq,
                        change: SyncChange::UserData {
                            item: row.id,
                            data: data.for_kind(row.kind),
                        },
                    });
                }
                entries.push(Entry {
                    seq,
                    change: SyncChange::Item(row),
                });
            } else if !first {
                entries.push(Entry {
                    seq: row.rev,
                    change: SyncChange::ItemRemoved {
                        id: row.id,
                        library: row.library_id,
                    },
                });
            }
        }
    }
    // User data rows changed after `from`.
    {
        let mut stmt = c
            .prepare_cached(
                "SELECT user_id, content_key, played, play_count, position_ms, is_favorite, rating, \
                 last_played_at, updated_at, favorited_at, position_file, rev FROM user_item_data \
                 WHERE user_id = ?1 AND rev > ?2 ORDER BY rev LIMIT ?3",
            )
            .db()?;
        let rows: Vec<(UserItemData, u64)> = stmt
            .query_map(params![idb(&user), from, n], |r| {
                let rev: i64 = r.get(11)?;
                Ok((row_to_data(r)?, u64::try_from(rev).unwrap_or(0)))
            })
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        note_source(&mut ceiling, rows.last().map(|r| r.1), rows.len(), n);
        for (data, rev) in rows {
            let ids = item_ids_with_key(c, &data.content_key)?;
            for row in load_items(c, &ids)? {
                if sees(c, &policy, &row) && row.missing_since.is_none() {
                    entries.push(Entry {
                        seq: rev,
                        change: SyncChange::UserData {
                            item: row.id,
                            data: data.clone().for_kind(row.kind),
                        },
                    });
                }
            }
        }
    }
    // Tombstones.
    if !first {
        let mut stmt = c
            .prepare_cached(
                "SELECT seq, entity, id, library_id FROM sync_tombstone WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            )
            .db()?;
        let rows: Vec<(u64, String, Id, Option<Id>)> = stmt
            .query_map(params![from, n], |r| {
                let seq: i64 = r.get(0)?;
                Ok((
                    u64::try_from(seq).unwrap_or(0),
                    r.get(1)?,
                    get_id(r, 2)?,
                    crate::sql::get_opt_id(r, 3)?,
                ))
            })
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        note_source(&mut ceiling, rows.last().map(|r| r.0), rows.len(), n);
        for (seq, entity, id, library) in rows {
            match (entity.as_str(), library) {
                ("library", _) if policy.can_see_library(id) => entries.push(Entry {
                    seq,
                    change: SyncChange::LibraryRemoved { id },
                }),
                ("library", _) => {}
                ("item", Some(library)) if policy.can_see_library(library) => {
                    entries.push(Entry {
                        seq,
                        change: SyncChange::ItemRemoved { id, library },
                    });
                }
                _ => {}
            }
        }
    }

    // Every source is complete up to `ceiling`; entries beyond it might miss smaller seqs.
    entries.retain(|e| e.seq <= ceiling);
    entries.sort_by_key(|e| e.seq);
    // At most `n` distinct seqs (one seq = one row, its riders stay with it).
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    let mut groups = 0usize;
    let mut prev: Option<u64> = None;
    let mut cut = entries.len();
    let mut last_kept = from_u;
    for (i, e) in entries.iter().enumerate() {
        if prev != Some(e.seq) {
            if groups == n {
                cut = i;
                break;
            }
            groups += 1;
            prev = Some(e.seq);
        }
        last_kept = e.seq;
    }
    let truncated = cut < entries.len();
    entries.truncate(cut);
    let has_more = truncated || ceiling != u64::MAX;
    let next_seq = if truncated {
        last_kept
    } else if ceiling != u64::MAX {
        ceiling
    } else {
        head
    };
    let mut seen: HashSet<(Id, u64)> = HashSet::new();
    let changes = entries
        .into_iter()
        .filter(|e| match &e.change {
            SyncChange::UserData { item, .. } => seen.insert((*item, e.seq)),
            _ => true,
        })
        .map(|e| e.change)
        .collect();
    Ok(SyncBatch {
        changes,
        next: SyncPos {
            generation,
            epoch,
            seq: next_seq,
        },
        has_more,
    })
}

/// `Policy::can_see` with the rating an item inherits from its season or series.
fn sees(c: &Connection, policy: &engine_domain::Policy, row: &engine_domain::ItemRow) -> bool {
    // Extras are reached through their movie or series, never synced as library items.
    row.kind != engine_domain::ItemKind::Extra
        && (!policy.has_tag_rules()
            || policy.tags_allow(&crate::repo::item::inherited_tags(c, row.id).unwrap_or_default()))
        && policy.can_see_inherited(row, || {
            engine_domain::inherited_rating(row, |id| {
                load_items(c, &[id]).ok().and_then(|v| v.into_iter().next())
            })
        })
}
