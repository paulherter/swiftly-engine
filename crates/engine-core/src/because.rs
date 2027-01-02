//! "Because you watched ...": one row of the start page, from the library and its metadata alone.

use engine_domain::{Id, ItemKind, ItemQuery, Result, SortField, SortOrder};

use crate::library::ItemView;
use crate::{Core, Session};

/// What a person watched last that the library has more of.
#[derive(Debug, Clone)]
pub struct Because {
    /// The film or series it goes by.
    pub of: ItemView,
    /// Titles like it that the person has not begun, best first.
    pub items: Vec<ItemView>,
}

/// Fewer titles than this are no row.
const FEWEST: usize = 5;
/// So many episodes of a series were watched before it counts as watched.
const EPISODES: usize = 3;
/// So many watched titles are tried until one gives a row.
const TRIES: usize = 4;
/// Older than this, it says nothing about today.
const FRESH_MS: i64 = 90 * 86_400_000;
const KEEP_MS: i64 = 10 * 60_000;

impl Core {
    /// `None`: nothing watched lately, or too little like it. Kept for some minutes; a mark of the
    /// person or a change of the library asks again.
    pub(crate) fn because(&self, s: &Session, limit: u32) -> Result<Option<Because>> {
        let key = (s.user.id, format!("because:{limit}"));
        let (now, changes) = (self.now(), self.hub().library_changes());
        // The first view is the title the row goes by.
        let split = |mut v: Vec<ItemView>| {
            (!v.is_empty()).then(|| Because {
                of: v.remove(0),
                items: v,
            })
        };
        if let Some((at, of, v)) = self.next_cache().get(&key)
            && now - at < KEEP_MS
            && *of == changes
        {
            return Ok(split(v.clone()));
        }
        let mut row = Vec::new();
        for id in self.watched_lately(s, now)? {
            // Hidden from this person since: no row, and no name.
            let Ok(of) = self.item(s, id) else { continue };
            let items = self.more_like(s, &of, limit as usize)?;
            if items.len() >= FEWEST {
                row = vec![of];
                row.extend(items);
                break;
            }
        }
        self.next_cache().insert(key, (now, changes, row.clone()));
        Ok(split(row))
    }

    /// The films and series watched last, newest first.
    fn watched_lately(&self, s: &Session, now: i64) -> Result<Vec<Id>> {
        let rows = self.items(
            s,
            ItemQuery {
                kinds: vec![ItemKind::Movie, ItemKind::Episode],
                recursive: true,
                is_played: Some(true),
                sort: vec![(SortField::DatePlayed, SortOrder::Descending)],
                limit: 60,
                skip_total: true,
                ..ItemQuery::default()
            },
        )?;
        let mut out: Vec<(Id, usize)> = Vec::new();
        for v in rows.items {
            let at = v.data.as_ref().and_then(|d| d.last_played_at);
            if at.is_none_or(|t| now - t > FRESH_MS) {
                continue;
            }
            let (id, n) = match &v.series {
                Some((series, _)) => (*series, 1),
                None if v.row.kind == ItemKind::Movie => (v.row.id, EPISODES),
                None => continue,
            };
            match out.iter_mut().find(|o| o.0 == id) {
                Some(o) => o.1 += n,
                None => out.push((id, n)),
            }
        }
        out.retain(|o| o.1 >= EPISODES);
        Ok(out.into_iter().take(TRIES).map(|o| o.0).collect())
    }

    /// Titles like `of` that share its genres and that the person has not touched.
    fn more_like(&self, s: &Session, of: &ItemView, limit: usize) -> Result<Vec<ItemView>> {
        // One shared genre alone ("Drama") is no reason.
        let need = of.genres.len().min(2);
        if need == 0 {
            return Ok(Vec::new());
        }
        let untouched = |v: &ItemView| {
            let begun = v
                .data
                .as_ref()
                .is_some_and(|d| d.played || d.position_ms > 0);
            let partly = match (v.counts, v.unplayed) {
                (Some(c), Some(n)) if v.row.kind == ItemKind::Series => n < c.recursive,
                _ => false,
            };
            !begun && !partly && !v.all_played()
        };
        let mut out = self.similar(s, of.row.id, 50)?;
        out.retain(|v| {
            let shared = v.genres.iter().filter(|g| of.genres.contains(g)).count();
            shared >= need && untouched(v)
        });
        out.truncate(limit);
        Ok(out)
    }
}
