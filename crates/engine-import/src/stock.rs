//! What the engine holds, as far as rights need it: every file of every library, what it is rated
//! and tagged with, and whether the library was read to the end.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_db::sql::{get_id, get_opt_id, map_sql};
use engine_domain::{Id, ItemKind, Library, Policy, Result, ScanState, meta::field, rating_age};
use rusqlite::Connection;

pub(crate) struct HereFile {
    pub library: Id,
    pub path: String,
    pub item: Option<Id>,
    pub size: i64,
    /// A scan did not find it any more; its disk may come back.
    pub missing: bool,
    /// `item` is only a slice of it (a track of an album with a cue sheet).
    pub cue: bool,
}

pub(crate) struct HereItem {
    pub library: Id,
    pub kind: ItemKind,
    pub parent: Option<Id>,
    pub title: String,
    pub rating: Option<String>,
    pub tags: Vec<String>,
    /// Fields a person edited by hand.
    pub locked: Vec<String>,
    pub files: usize,
    pub children: usize,
}

#[derive(Default)]
pub(crate) struct Stock {
    pub libs: Vec<Library>,
    /// Folders that stay out of the library around them.
    pub closed: Vec<PathBuf>,
    /// Libraries that hold, or may hold, titles nobody has seen yet.
    pub unread: HashSet<Id>,
    pub files: Vec<HereFile>,
    pub items: HashMap<Id, HereItem>,
}

/// A scan has stored all titles of it.
pub(crate) fn is_read(c: &Connection, l: &Library) -> Result<bool> {
    Ok(match &l.state {
        ScanState::Done { .. } | ScanState::Probing { .. } | ScanState::Reconciling => true,
        ScanState::Parsing { total: 0, .. } => was_read(c, l)?,
        ScanState::Parsing { done, total } => done == total,
        _ => false,
    })
}

/// A scan that found nothing to parse says 0 of 0 until its files are probed, which is after those
/// of all other libraries. That is "read" when every folder is noted: a scan notes one only after all
/// titles are stored. None may be new, gone or to be read again (fingerprint 0). Where no scan came to
/// its end yet, each folder must also have as many below it as the scan counted. In doubt no.
/// A song whose tags could not be read is no reason to wait: they were tried before its title was
/// stored, and probing never changes a title.
fn was_read(c: &Connection, l: &Library) -> Result<bool> {
    for r in &l.roots {
        if !root_seen(c, l, r)? {
            return Ok(false);
        }
    }
    let open: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM dir WHERE library_id = ?1 AND fingerprint = 0 \
             AND missing_since IS NULL) \
             OR (?2 AND EXISTS(SELECT 1 FROM dir d LEFT JOIN \
             (SELECT parent_id, COUNT(*) AS n FROM dir WHERE library_id = ?1 GROUP BY parent_id) s \
             ON s.parent_id = d.id WHERE d.library_id = ?1 AND d.missing_since IS NULL \
             AND d.num_subdirs > COALESCE(s.n, 0)))",
            rusqlite::params![engine_db::sql::idb(&l.id), l.last_scan_at.is_none()],
            |r| r.get(0),
        )
        .map_err(map_sql)?;
    Ok(!open)
}

/// The folders of a library that a scan really looked into; one that was not there is missing.
fn root_seen(c: &Connection, l: &Library, root: &Path) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dir WHERE library_id = ?1 AND path = ?2 \
         AND missing_since IS NULL AND unreadable_since IS NULL)",
        rusqlite::params![engine_db::sql::idb(&l.id), root.to_string_lossy()],
        |r| r.get(0),
    )
    .map_err(map_sql)
}

/// The titles of `l` are stored, but the scan has not noted its folders yet.
pub(crate) fn folders_open(c: &Connection, l: &Library) -> Result<bool> {
    let any: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM item WHERE library_id = ?1)",
            [engine_db::sql::idb(&l.id)],
            |r| r.get(0),
        )
        .map_err(map_sql)?;
    if !any {
        return Ok(false);
    }
    for r in &l.roots {
        if !root_seen(c, l, r)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn read(c: &Connection) -> Result<Stock> {
    let mut out = Stock {
        libs: engine_db::repo::library::list(c)?,
        closed: engine_db::repo::library::closed_folders(c)?,
        ..Stock::default()
    };
    let mut st = c
        .prepare("SELECT DISTINCT library_id FROM dir WHERE unreadable_since IS NOT NULL AND missing_since IS NULL")
        .map_err(map_sql)?;
    for id in st.query_map([], |r| get_id(r, 0)).map_err(map_sql)? {
        out.unread.insert(id.map_err(map_sql)?);
    }
    for l in &out.libs {
        let mut seen = is_read(c, l)?;
        for r in &l.roots {
            seen = seen && root_seen(c, l, r)?;
        }
        if !seen {
            out.unread.insert(l.id);
        }
    }
    let mut st = c
        .prepare(
            "SELECT id, library_id, kind, parent_id, title, official_rating, locked_fields FROM item",
        )
        .map_err(map_sql)?;
    let rows = st
        .query_map([], |r| {
            let kind: String = r.get(2)?;
            let locked: String = r.get(6)?;
            let item = HereItem {
                library: get_id(r, 1)?,
                kind: kind.parse().unwrap_or(ItemKind::Video),
                parent: get_opt_id(r, 3)?,
                title: r.get(4)?,
                rating: r.get::<_, Option<String>>(5)?.filter(|t| !t.is_empty()),
                locked: serde_json::from_str(&locked).unwrap_or_default(),
                tags: Vec::new(),
                files: 0,
                children: 0,
            };
            Ok((get_id(r, 0)?, item))
        })
        .map_err(map_sql)?;
    for row in rows {
        let (id, item) = row.map_err(map_sql)?;
        out.items.insert(id, item);
    }
    let up: Vec<Id> = out.items.values().filter_map(|i| i.parent).collect();
    for p in up {
        if let Some(i) = out.items.get_mut(&p) {
            i.children += 1;
        }
    }
    let mut st = c
        .prepare("SELECT item_id, value FROM item_value WHERE kind = 'tag'")
        .map_err(map_sql)?;
    let rows = st
        .query_map([], |r| Ok((get_id(r, 0)?, r.get::<_, String>(1)?)))
        .map_err(map_sql)?;
    for row in rows {
        let (id, tag) = row.map_err(map_sql)?;
        if let Some(i) = out.items.get_mut(&id) {
            i.tags.push(tag);
        }
    }
    // Missing files count: their disk may come back. Subtitles, pictures beside a film and the like
    // belong to no title of their own.
    let mut st = c
        .prepare(
            "SELECT d.library_id, d.path, f.name, f.item_id, f.size, f.missing_since IS NOT NULL, 0 \
             FROM file f JOIN dir d ON d.id = f.dir_id \
             WHERE f.item_id IS NOT NULL OR f.kind IN ('video', 'audio', 'book') \
             UNION ALL \
             SELECT d.library_id, d.path, f.name, c.item_id, f.size, f.missing_since IS NOT NULL, 1 \
             FROM cue_track c JOIN file f ON f.id = c.file_id JOIN dir d ON d.id = f.dir_id",
        )
        .map_err(map_sql)?;
    let rows = st
        .query_map([], |r| {
            let dir: String = r.get(1)?;
            let name: String = r.get(2)?;
            Ok(HereFile {
                library: get_id(r, 0)?,
                path: format!("{}/{name}", dir.trim_end_matches('/')),
                item: get_opt_id(r, 3)?,
                size: r.get(4)?,
                missing: r.get(5)?,
                cue: r.get(6)?,
            })
        })
        .map_err(map_sql)?;
    for row in rows {
        let f = row.map_err(map_sql)?;
        if let Some(i) = f.item.and_then(|i| out.items.get_mut(&i)) {
            i.files += 1;
        }
        out.files.push(f);
    }
    Ok(out)
}

impl Stock {
    /// An item with its season and series.
    pub fn line(&self, id: Id) -> impl Iterator<Item = &HereItem> {
        let mut next = Some(id);
        std::iter::from_fn(move || {
            let i = self.items.get(&next?)?;
            next = i.parent;
            Some(i)
        })
        .take(3)
    }

    /// The rating that counts: its own, else the one of its season or series.
    pub fn rating(&self, id: Id) -> Option<&str> {
        self.line(id).find_map(|i| i.rating.as_deref())
    }

    pub fn is_locked(&self, id: Id, what: &str) -> bool {
        self.items.get(&id).is_some_and(|i| i.is_locked(what))
    }

    /// The title has the tag (in lower case) for good, by itself or from its season or series.
    pub fn has_locked_tag(&self, id: Id, tag: &str) -> bool {
        self.line(id).any(|i| {
            i.is_locked(field::TAGS) && i.tags.iter().any(|t| t.trim().to_lowercase() == tag)
        })
    }

    /// The title is hidden from an account with these rights, and nothing but a person's hand
    /// changes that: the rating or the tag that does it is locked.
    pub fn stays_hidden(&self, p: &Policy, id: Id) -> bool {
        let max = p.parental_rating.as_deref().map(rating_age);
        if max == Some(None) {
            return true;
        }
        if p.blocked_tags
            .iter()
            .any(|t| self.has_locked_tag(id, &t.trim().to_lowercase()))
        {
            return true;
        }
        let Some(max) = max.flatten() else {
            return false;
        };
        for i in self.line(id) {
            if !i.is_locked(field::OFFICIAL_RATING) {
                return false;
            }
            if let Some(r) = &i.rating {
                return rating_age(r).is_some_and(|age| age > max);
            }
        }
        false
    }

    /// An account with these rights sees the title as it is now.
    pub fn shows(&self, p: &Policy, id: Id) -> bool {
        let Some(i) = self.items.get(&id) else {
            return false;
        };
        let tags: Vec<String> = self.line(id).flat_map(|i| i.tags.clone()).collect();
        p.can_see_library(i.library)
            && p.allows_external_title(i.kind, self.rating(id))
            && p.tags_allow(&tags)
    }

    /// Notes what [`write_mark`] will write.
    pub fn mark(&mut self, w: &MarkWrite) {
        let Some(i) = self.items.get_mut(&w.item) else {
            return;
        };
        if w.hold || w.rating.is_some() {
            i.rating.clone_from(&w.rating);
        }
        if w.hold {
            i.locked.push(field::OFFICIAL_RATING.to_owned());
        }
        if !w.tags.is_empty() {
            i.tags.extend(w.tags.iter().cloned());
            i.locked.push(field::TAGS.to_owned());
        }
    }
}

impl HereItem {
    pub fn is_locked(&self, what: &str) -> bool {
        self.locked.iter().any(|l| l == what)
    }
}

/// What the old server knew about a title and the engine has to know too, or somebody would see it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MarkWrite {
    pub item: Id,
    pub rating: Option<String>,
    /// The metadata job must not loosen it: `rating` is written as it is and locked, an empty one too
    /// (then the one of its season or series counts).
    pub hold: bool,
    pub tags: Vec<String>,
    /// `tags` are all it has from now on: a tag of an earlier import goes.
    pub exact: bool,
    /// The lock on the tags was only there for such a tag.
    pub unlock: bool,
}

/// The tags of a title itself as they are now.
pub(crate) fn tags_now(tx: &engine_db::sync::Tx<'_>, item: Id) -> Result<Vec<String>> {
    let q = "SELECT value FROM item_value WHERE item_id = ?1 AND kind = 'tag'";
    let mut st = tx.conn().prepare(q).map_err(map_sql)?;
    let rows = st
        .query_map([engine_db::sql::idb(&item)], |r| r.get(0))
        .map_err(map_sql)?;
    rows.collect::<std::result::Result<_, _>>().map_err(map_sql)
}

/// Writes one of them; a held field is locked like one an administrator edited.
pub(crate) fn write_mark(tx: &mut engine_db::sync::Tx<'_>, w: &MarkWrite) -> Result<()> {
    let id = engine_db::sql::idb(&w.item);
    let c = tx.conn();
    let locked: String = c
        .query_row("SELECT locked_fields FROM item WHERE id = ?1", [&id], |r| {
            r.get(0)
        })
        .map_err(map_sql)?;
    let mut locked: Vec<String> = serde_json::from_str(&locked).unwrap_or_default();
    let mut lock = |name: &str| {
        if !locked.iter().any(|l| l == name) {
            locked.push(name.to_owned());
        }
    };
    if w.hold || w.rating.is_some() {
        c.execute(
            "UPDATE item SET official_rating = ?2 WHERE id = ?1",
            rusqlite::params![&id, w.rating],
        )
        .map_err(map_sql)?;
    }
    if w.hold {
        lock(field::OFFICIAL_RATING);
    }
    if w.exact {
        c.execute(
            "DELETE FROM item_value WHERE item_id = ?1 AND kind = 'tag'",
            [&id],
        )
        .map_err(map_sql)?;
    }
    for t in &w.tags {
        c.execute(
            "INSERT OR IGNORE INTO item_value(item_id, kind, value) VALUES (?1, 'tag', ?2)",
            rusqlite::params![&id, t],
        )
        .map_err(map_sql)?;
        lock(field::TAGS);
    }
    if w.unlock {
        locked.retain(|l| l != field::TAGS);
    }
    let locked = serde_json::Value::from(locked).to_string();
    c.execute(
        "UPDATE item SET locked_fields = ?2 WHERE id = ?1",
        rusqlite::params![&id, locked],
    )
    .map_err(map_sql)?;
    tx.touch_item(w.item);
    Ok(())
}
