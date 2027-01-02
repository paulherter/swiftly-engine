//! Long lists that are counted or sorted, not shown: only what that takes is read.

use std::collections::HashMap;

use engine_domain::{Id, ItemKind, ItemQuery, ItemRow, Result};

use crate::library::{cue_length, effective_runtime_ms};
use crate::{Core, Session};

/// A song of such a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SongFacts {
    pub id: Id,
    pub album: Option<Id>,
    /// The same as [`crate::ItemView`] says; only read by [`Core::song_lengths`].
    pub runtime_ms: Option<i64>,
    /// How often the person played it; only read by [`Core::song_plays`].
    pub plays: u32,
}

impl SongFacts {
    fn of(row: &ItemRow) -> Self {
        SongFacts {
            id: row.id,
            album: row.parent_id,
            runtime_ms: row.runtime_ms,
            plays: 0,
        }
    }
}

impl Core {
    /// The ids of a whole list, in its order.
    pub fn list_ids(&self, s: &Session, mut q: ItemQuery, most: usize) -> Result<Vec<Id>> {
        q.start = 0;
        q.no_files = true;
        let (rows, _, _) = self.scoped(|| self.listed_rows(s, q, Some(most)))?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    /// How many songs these albums have.
    pub fn album_sizes(&self, ids: &[Id]) -> Result<HashMap<Id, u32>> {
        let counts = self.r().items.children_counts(ids)?;
        Ok(counts.into_iter().map(|(id, n)| (id, n.children)).collect())
    }

    /// The songs of a whole list and how often the person played them.
    pub fn song_plays(&self, s: &Session, mut q: ItemQuery, most: usize) -> Result<Vec<SongFacts>> {
        q.start = 0;
        q.kinds = vec![ItemKind::Track];
        q.no_files = true;
        let (rows, _, _) = self.scoped(|| self.listed_rows(s, q, Some(most)))?;
        let keys: Vec<String> = rows.iter().map(|r| r.content_key.clone()).collect();
        let plays: HashMap<String, u32> = (self.r().data.get_many(s.user.id, &keys)?)
            .into_iter()
            .map(|d| (d.content_key, d.play_count))
            .collect();
        Ok(rows
            .iter()
            .map(|r| SongFacts {
                plays: plays.get(&r.content_key).copied().unwrap_or(0),
                ..SongFacts::of(r)
            })
            .collect())
    }

    /// The songs among `ids` the person may see, and how long they are.
    pub fn song_lengths(&self, s: &Session, ids: &[Id]) -> Result<HashMap<Id, SongFacts>> {
        let mut out = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let q = ItemQuery {
                ids: chunk.to_vec(),
                kinds: vec![ItemKind::Track],
                limit: ItemQuery::MAX_LIMIT,
                skip_total: true,
                ..ItemQuery::default()
            };
            let (rows, _, _) = self.scoped(|| self.listed_rows(s, q, None))?;
            let own: Vec<Id> = rows.iter().map(|r| r.id).collect();
            let files: Vec<Id> = rows.iter().flat_map(Self::probe_candidates).collect();
            let durations = self.r().files.durations(&files)?;
            let cues = self.r().items.cue_tracks(&own)?;
            out.extend(rows.iter().map(|r| {
                let probed = match cues.get(&r.id) {
                    Some(c) => cue_length(c, durations.get(&c.file_id).copied()),
                    None => Self::probed_from(r, &durations),
                };
                let facts = SongFacts {
                    runtime_ms: effective_runtime_ms(probed, r.runtime_ms),
                    ..SongFacts::of(r)
                };
                (r.id, facts)
            }));
        }
        Ok(out)
    }
}
