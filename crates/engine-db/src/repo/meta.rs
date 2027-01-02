//! `MetaRepo`: metadata writes with `locked_fields`, genres/studios, people, collections.

use engine_domain::meta::field;
use engine_domain::{
    EngineError, FILE_TAG, FirstRead, Id, MetaPatch, PersonCredit, PersonRow, PersonView, Provider,
    Result, Unread,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

fn locked(c: &Connection, item: Id) -> Result<Vec<String>> {
    let s: Option<String> = c
        .query_row(
            "SELECT locked_fields FROM item WHERE id = ?1",
            [idb(&item)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    let s = s.ok_or(EngineError::NotFound)?;
    Ok(serde_json::from_str(&s).unwrap_or_default())
}

/// Sets one text/number column when the field is open and the value is new.
fn set_col<T: rusqlite::ToSql + PartialEq + rusqlite::types::FromSql>(
    tx: &Tx<'_>,
    item: Id,
    col: &'static str,
    name: &'static str,
    value: &Option<T>,
    lock: &[String],
    written: &mut Vec<String>,
) -> Result<()> {
    let Some(v) = value else { return Ok(()) };
    if lock.iter().any(|l| l == name) {
        return Ok(());
    }
    let c = tx.conn();
    // `col` is one of the literals below, never request data.
    let old: Option<T> = c
        .query_row(
            &format!("SELECT {col} FROM item WHERE id = ?1"),
            [idb(&item)],
            |r| r.get(0),
        )
        .db()?;
    if old.as_ref() == Some(v) {
        return Ok(());
    }
    c.execute(
        &format!("UPDATE item SET {col} = ?2 WHERE id = ?1"),
        params![idb(&item), v],
    )
    .db()?;
    written.push(name.to_owned());
    Ok(())
}

fn set_values(tx: &Tx<'_>, item: Id, kind: &str, vals: &[String]) -> Result<bool> {
    let c = tx.conn();
    let old = values(c, item, kind)?;
    if old == vals {
        return Ok(false);
    }
    c.execute(
        "DELETE FROM item_value WHERE item_id = ?1 AND kind = ?2",
        params![idb(&item), kind],
    )
    .db()?;
    for v in vals {
        c.execute(
            "INSERT OR IGNORE INTO item_value(item_id, kind, value) VALUES (?1,?2,?3)",
            params![idb(&item), kind, v],
        )
        .db()?;
    }
    Ok(true)
}

fn set_people(tx: &Tx<'_>, item: Id, people: &[PersonCredit]) -> Result<bool> {
    let c = tx.conn();
    let old: Vec<(String, String, Option<String>)> = people_of(c, item)?
        .into_iter()
        .map(|p| (p.name, p.kind, p.role))
        .collect();
    let new: Vec<(String, String, Option<String>)> = people
        .iter()
        .map(|p| (p.name.clone(), p.kind.clone(), p.role.clone()))
        .collect();
    if old == new {
        return Ok(false);
    }
    c.execute("DELETE FROM item_person WHERE item_id = ?1", [idb(&item)])
        .db()?;
    for (ord, p) in people.iter().enumerate() {
        let existing: Option<Id> = match p.tmdb_id {
            Some(t) => c
                .query_row("SELECT id FROM person WHERE tmdb_id = ?1", [t], |r| {
                    get_id(r, 0)
                })
                .optional()
                .db()?,
            None => c
                .query_row(
                    "SELECT id FROM person WHERE name = ?1 AND tmdb_id IS NULL",
                    [&p.name],
                    |r| get_id(r, 0),
                )
                .optional()
                .db()?,
        };
        let pid = match existing {
            Some(id) => id,
            None => {
                let id = new_id();
                c.execute(
                    "INSERT INTO person(id, name, sort_name, tmdb_id) VALUES (?1,?2,?3,?4)",
                    params![idb(&id), p.name, p.name.to_lowercase(), p.tmdb_id],
                )
                .db()?;
                id
            }
        };
        c.execute(
            "INSERT OR REPLACE INTO item_person(item_id, person_id, role, kind, ord) VALUES (?1,?2,?3,?4,?5)",
            params![idb(&item), idb(&pid), p.role, p.kind, ord as i64],
        )
        .db()?;
    }
    Ok(true)
}

fn find_or_make_collection(
    tx: &mut Tx<'_>,
    library: Id,
    tmdb_id: &str,
    name: &str,
    now: i64,
) -> Result<Id> {
    let key = format!("collection:tmdb:{tmdb_id}");
    let c = tx.conn();
    let existing: Option<Id> = c
        .query_row(
            "SELECT id FROM item WHERE library_id = ?1 AND logical_key = ?2",
            params![idb(&library), key],
            |r| get_id(r, 0),
        )
        .optional()
        .db()?;
    if let Some(id) = existing {
        // The name TMDB has now, in the language of the library, as long as the one there is ours:
        // everything a person does to a collection moves `modified_at` or locks a field.
        let renamed = c
            .execute(
                "UPDATE item SET title = ?2, sort_title = ?3 WHERE id = ?1 AND title <> ?2 \
                 AND modified_at = added_at AND COALESCE(locked_fields, '[]') IN ('', '[]') \
                 AND EXISTS (SELECT 1 FROM collection WHERE item_id = ?1 AND source = 'tmdb')",
                params![idb(&id), name, name.to_lowercase()],
            )
            .db()?;
        if renamed > 0 {
            tx.touch_item(id);
        }
        return Ok(id);
    }
    let id = new_id();
    c.execute(
        "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, confidence, added_at, modified_at) \
         VALUES (?1,?2,'collection',NULL,?3,?3,?4,?5,'strict',?6,?6)",
        params![idb(&id), idb(&library), key, name, name.to_lowercase(), now],
    )
    .db()?;
    c.execute(
        "INSERT INTO collection(item_id, source) VALUES (?1,'tmdb')",
        [idb(&id)],
    )
    .db()?;
    tx.touch_item(id);
    Ok(id)
}

pub fn apply(tx: &mut Tx<'_>, item: Id, p: &MetaPatch, now: i64) -> Result<Vec<String>> {
    let lock = locked(tx.conn(), item)?;
    let own = values(tx.conn(), item, PLUGIN_TAG)?;
    if let Some(tags) = p.tags.as_ref().filter(|_| !own.is_empty())
        && !lock.iter().any(|l| l == field::TAGS)
    {
        // The tags of the plugins stay beside the ones that come in; one that comes in as well is
        // no longer the plugin's.
        let own: Vec<String> = own
            .into_iter()
            .filter(|o| !tags.iter().any(|t| same_tag(t, o)))
            .collect();
        set_values(tx, item, PLUGIN_TAG, &own)?;
        let mut p = p.clone();
        p.tags = Some(tags.iter().cloned().chain(own).collect());
        return apply_with(tx, item, &p, now, &lock);
    }
    apply_with(tx, item, p, now, &lock)
}

/// Kind of the values that say which tags of an item a plugin added.
const PLUGIN_TAG: &str = "plugin_tag";

fn same_tag(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// A tag of a plugin, on or off, without a lock.
pub fn plugin_tag(tx: &mut Tx<'_>, item: Id, tag: &str, on: bool) -> Result<bool> {
    locked(tx.conn(), item)?;
    let mut own = values(tx.conn(), item, PLUGIN_TAG)?;
    let mut all = values(tx.conn(), item, "tag")?;
    let there = |l: &[String]| l.iter().any(|t| same_tag(t, tag));
    if if on { there(&all) } else { !there(&own) } {
        return Ok(false);
    }
    for l in [&mut own, &mut all] {
        if on {
            l.push(tag.trim().to_owned());
        } else {
            l.retain(|t| !same_tag(t, tag));
        }
    }
    set_values(tx, item, PLUGIN_TAG, &own)?;
    set_values(tx, item, "tag", &all)?;
    tx.touch_item(item);
    Ok(true)
}

/// Somebody added these tags by hand: they are no longer a plugin's, and the list is locked like
/// after every edit. Returns whether one was a plugin's.
pub fn claim_tags(tx: &mut Tx<'_>, item: Id, tags: &[String]) -> Result<bool> {
    let mut own = values(tx.conn(), item, PLUGIN_TAG)?;
    let before = own.len();
    own.retain(|o| !tags.iter().any(|t| same_tag(t, o)));
    if own.len() == before {
        return Ok(false);
    }
    set_values(tx, item, PLUGIN_TAG, &own)?;
    let mut lock = locked(tx.conn(), item)?;
    if !lock.iter().any(|l| l == field::TAGS) {
        lock.push(field::TAGS.to_owned());
    }
    set_locked(tx, item, &lock)?;
    Ok(true)
}

/// The tags its NFO file has now. They stand beside those from elsewhere (the old server, a plugin);
/// one that left the file goes again, and a list somebody edited by hand stays as it is.
pub fn file_tags(tx: &mut Tx<'_>, item: Id, tags: &[String]) -> Result<bool> {
    if locked(tx.conn(), item)?.iter().any(|l| l == field::TAGS) {
        return Ok(false);
    }
    let was = values(tx.conn(), item, FILE_TAG)?;
    let mut all = values(tx.conn(), item, "tag")?;
    let mut plugin = values(tx.conn(), item, PLUGIN_TAG)?;
    let has = |l: &[String], tag: &str| l.iter().any(|t| same_tag(t, tag));
    let mut own: Vec<String> = Vec::new();
    for t in tags.iter().filter(|t| !t.trim().is_empty()) {
        if has(&own, t) {
            continue;
        }
        if !has(&all, t) {
            all.push(t.trim().to_owned());
            own.push(t.trim().to_owned());
        } else if has(&was, t) || has(&plugin, t) {
            own.push(t.trim().to_owned());
        }
    }
    all.retain(|t| !has(&was, t) || has(&own, t));
    plugin.retain(|t| !has(&own, t));
    set_values(tx, item, FILE_TAG, &own)?;
    let less = set_values(tx, item, PLUGIN_TAG, &plugin)?;
    if !set_values(tx, item, "tag", &all)? && !less {
        return Ok(false);
    }
    tx.touch_item(item);
    touch_below(tx, item)?;
    Ok(true)
}

/// Titles whose NFO file nobody tried to read (or `failed`: could not be read), films and series first.
pub fn unread(c: &Connection, failed: bool, limit: u32) -> Result<Vec<Id>> {
    c.prepare_cached(
        // `CROSS JOIN`: from the few that are unread, never through every title (asked every few seconds).
        "SELECT h.item_id FROM item_unread h CROSS JOIN item i ON i.id = h.item_id \
         WHERE h.nfo = 1 AND (h.why IS NOT NULL) = ?1 AND i.missing_since IS NULL \
         ORDER BY i.kind NOT IN ('movie', 'series'), i.added_at DESC LIMIT ?2",
    )
    .db()?
    .query_map(rusqlite::params![failed, limit], |r| get_id(r, 0))
    .db()?
    .collect::<rusqlite::Result<_>>()
    .db()
}

/// Nobody tried to read the NFO file of one of these titles, or of what it lies in.
pub fn any_unread(c: &Connection, items: &[Id]) -> Result<bool> {
    let mut stmt = c
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM item i LEFT JOIN item p ON p.id = i.parent_id \
             JOIN item_unread h ON h.item_id IN (i.id, p.id, p.parent_id) \
             WHERE i.id = ?1 AND i.missing_since IS NULL AND h.nfo = 1 AND h.why IS NULL)",
        )
        .db()?;
    for id in items {
        if stmt.query_row([idb(id)], |r| r.get(0)).db()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the rating or the tags of a title matter for anybody. Only then a title that was read has
/// to reach the apps again.
fn somebody_is_limited(c: &Connection) -> Result<bool> {
    let all: Vec<String> = c
        .prepare_cached("SELECT policy FROM user")
        .db()?
        .query_map([], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    Ok(all
        .iter()
        .any(|p| serde_json::from_str::<engine_domain::Policy>(p).map_or(true, |p| p.is_limited())))
}

/// What the NFO files of these titles say, in one go with the end of their being unread.
/// Returns those that got their rating from it.
pub fn first_read(tx: &mut Tx<'_>, reads: &[(Id, FirstRead)]) -> Result<Vec<Id>> {
    let mut rated = Vec::new();
    let limited = somebody_is_limited(tx.conn())?;
    for (item, r) in reads {
        if let Some(tags) = &r.tags {
            file_tags(tx, *item, tags)?;
        }
        if let Some(rating) = r.rating.as_deref().filter(|x| !x.trim().is_empty())
            && !locked(tx.conn(), *item)?
                .iter()
                .any(|l| l == field::OFFICIAL_RATING)
        {
            let new = tx
                .conn()
                .execute(
                    "UPDATE item SET official_rating = ?2 \
                     WHERE id = ?1 AND COALESCE(official_rating, '') = ''",
                    rusqlite::params![idb(item), rating],
                )
                .db()?;
            if new > 0 {
                rated.push(*item);
                tx.touch_item(*item);
            }
        }
        if let Some(why) = &r.failed {
            tx.conn()
                .execute(
                    "UPDATE item_unread SET why = ?2 WHERE item_id = ?1 AND nfo = 1",
                    rusqlite::params![idb(item), why],
                )
                .db()?;
            continue;
        }
        let open = tx
            .conn()
            .execute(
                "UPDATE item_unread SET nfo = 0, why = NULL, rating = rating AND ?2 \
                 WHERE item_id = ?1 AND (nfo = 1 OR (rating = 1 AND NOT ?2))",
                rusqlite::params![idb(item), r.rating_to_come],
            )
            .db()?;
        if open > 0 {
            opened(tx, *item, limited)?;
        }
    }
    Ok(rated)
}

/// The look-up of the rating ended, or why it did not.
pub fn rating_read(tx: &mut Tx<'_>, item: Id, failed: Option<&str>) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE item_unread SET rating = ?2 IS NOT NULL, \
             why = CASE WHEN nfo = 1 THEN why ELSE ?2 END WHERE item_id = ?1 AND rating = 1",
            rusqlite::params![idb(&item), failed],
        )
        .db()?;
    if n > 0 && failed.is_none() {
        let limited = somebody_is_limited(tx.conn())?;
        opened(tx, item, limited)?;
    }
    Ok(())
}

fn opened(tx: &mut Tx<'_>, item: Id, limited: bool) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM item_unread WHERE item_id = ?1 AND nfo = 0 AND rating = 0",
            [idb(&item)],
        )
        .db()?;
    if limited {
        tx.touch_item(item);
        touch_below(tx, item)?;
    }
    Ok(())
}

/// How many titles something went wrong with, and the first `limit` of them. A rating nobody found
/// yet only counts while the title has none.
pub fn unread_problems(c: &Connection, limit: u32) -> Result<(u64, Vec<Unread>)> {
    macro_rules! from {
        () => {
            " FROM item_unread h CROSS JOIN item i ON i.id = h.item_id \
             WHERE h.why IS NOT NULL AND i.missing_since IS NULL \
             AND (h.nfo = 1 OR COALESCE(i.official_rating, '') = '')"
        };
    }
    let n: i64 = c
        .query_row(concat!("SELECT COUNT(*)", from!()), [], |r| r.get(0))
        .db()?;
    let list = c
        .prepare_cached(concat!(
            "SELECT i.title, h.why",
            from!(),
            " ORDER BY i.title LIMIT ?1"
        ))
        .db()?
        .query_map([limit], |r| {
            Ok(Unread {
                title: r.get(0)?,
                why: r.get(1)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    Ok((u64::try_from(n).unwrap_or(0), list))
}

/// Who may see what lies in a series, a season, an album or an artist follows their tags: the apps
/// ask for it again.
fn touch_below(tx: &mut Tx<'_>, item: Id) -> Result<()> {
    let below: Vec<Id> = tx
        .conn()
        .prepare_cached(
            "SELECT id FROM item WHERE parent_id = ?1 \
             UNION SELECT i.id FROM item i JOIN item p ON p.id = i.parent_id WHERE p.parent_id = ?1",
        )
        .db()?
        .query_map([idb(&item)], |r| get_id(r, 0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    for id in below {
        tx.touch_item(id);
    }
    Ok(())
}

/// A hand edit (one transaction): the fields the patch names are written even when locked, then
/// locked together with the fields that were locked before.
pub fn edit(tx: &mut Tx<'_>, item: Id, p: &MetaPatch, now: i64) -> Result<Vec<String>> {
    let was = locked(tx.conn(), item)?;
    let named = engine_domain::patch_fields(p);
    let open: Vec<String> = was.iter().filter(|l| !named.contains(l)).cloned().collect();
    if let Some(tags) = &p.tags {
        // A list by hand often has everything in it that was there. What stays in it stays what it
        // was; only a tag that is added belongs to a person ([`claim_tags`]).
        let mut own = values(tx.conn(), item, PLUGIN_TAG)?;
        own.retain(|o| tags.iter().any(|t| same_tag(t, o)));
        set_values(tx, item, PLUGIN_TAG, &own)?;
    }
    let w = apply_with(tx, item, p, now, &open)?;
    let mut all = was;
    for n in named {
        if !all.contains(&n) {
            all.push(n);
        }
    }
    set_locked(tx, item, &all)?;
    Ok(w)
}

fn apply_with(
    tx: &mut Tx<'_>,
    item: Id,
    p: &MetaPatch,
    now: i64,
    lock: &[String],
) -> Result<Vec<String>> {
    let mut w = Vec::new();
    let t = &*tx;
    set_col(t, item, "title", field::TITLE, &p.title, lock, &mut w)?;
    set_col(
        t,
        item,
        "sort_title",
        field::SORT_TITLE,
        &p.sort_title,
        lock,
        &mut w,
    )?;
    if let Some(title) = &p.title
        && w.iter().any(|f| f == field::TITLE)
        && !lock.iter().any(|l| l == field::SORT_TITLE)
        && p.sort_title.is_none()
    {
        t.conn()
            .execute(
                "UPDATE item SET sort_title = ?2 WHERE id = ?1",
                params![idb(&item), title.to_lowercase()],
            )
            .db()?;
    }
    set_col(
        t,
        item,
        "original_title",
        field::ORIGINAL_TITLE,
        &p.original_title,
        lock,
        &mut w,
    )?;
    set_col(
        t,
        item,
        "overview",
        field::OVERVIEW,
        &p.overview,
        lock,
        &mut w,
    )?;
    set_col(t, item, "tagline", field::TAGLINE, &p.tagline, lock, &mut w)?;
    set_col(t, item, "year", field::YEAR, &p.year, lock, &mut w)?;
    set_col(
        t,
        item,
        "premiere_at",
        field::PREMIERE,
        &p.premiere_at,
        lock,
        &mut w,
    )?;
    set_col(
        t,
        item,
        "runtime_ms",
        field::RUNTIME,
        &p.runtime_ms,
        lock,
        &mut w,
    )?;
    set_col(
        t,
        item,
        "official_rating",
        field::OFFICIAL_RATING,
        &p.official_rating,
        lock,
        &mut w,
    )?;
    set_col(
        t,
        item,
        "community_rating",
        field::COMMUNITY_RATING,
        &p.community_rating,
        lock,
        &mut w,
    )?;
    set_col(
        t,
        item,
        "critic_rating",
        field::CRITIC_RATING,
        &p.critic_rating,
        lock,
        &mut w,
    )?;
    let open = |n: &str| !lock.iter().any(|l| l == n);
    if let Some(g) = &p.genres
        && open(field::GENRES)
        && set_values(t, item, "genre", g)?
    {
        w.push(field::GENRES.to_owned());
    }
    if let Some(s) = &p.studios
        && open(field::STUDIOS)
        && set_values(t, item, "studio", s)?
    {
        w.push(field::STUDIOS.to_owned());
    }
    if let Some(g) = &p.tags
        && open(field::TAGS)
        && set_values(t, item, "tag", g)?
    {
        w.push(field::TAGS.to_owned());
    }
    if let Some(list) = &p.trailers {
        let vals: Vec<String> = list
            .iter()
            .map(engine_domain::NetTrailer::to_value)
            .collect();
        if set_values(t, item, engine_domain::NetTrailer::VALUE_KIND, &vals)? {
            w.push("trailers".to_owned());
        }
    }
    if let Some(st) = p.series_status {
        let vals = [st.as_str().to_owned()];
        if set_values(t, item, engine_domain::SeriesStatus::VALUE_KIND, &vals)? {
            w.push("series_status".to_owned());
        }
    }
    if let Some(pe) = &p.people
        && open(field::PEOPLE)
        && set_people(t, item, pe)?
    {
        w.push(field::PEOPLE.to_owned());
    }
    if let Some((before_season, before_episode, after_season)) = p.airs {
        // Only episodes have the columns; the UPDATE matches nothing for any other item.
        let c = tx.conn();
        let mut n = c
            .execute(
                "UPDATE episode SET airs_before_season = ?2, airs_before_episode = ?3 \
                 WHERE item_id = ?1 AND (airs_before_season IS NOT ?2 OR airs_before_episode IS NOT ?3)",
                params![idb(&item), before_season, before_episode],
            )
            .db()?;
        n += match after_season {
            Some(a) => c
                .execute(
                    "INSERT INTO episode_airs_after(item_id, season) SELECT item_id, ?2 FROM episode WHERE item_id = ?1 \
                     ON CONFLICT(item_id) DO UPDATE SET season = excluded.season WHERE season IS NOT excluded.season",
                    params![idb(&item), a],
                )
                .db()?,
            None => c
                .execute(
                    "DELETE FROM episode_airs_after WHERE item_id = ?1",
                    [idb(&item)],
                )
                .db()?,
        };
        if n > 0 {
            w.push("airs".to_owned());
        }
    }
    for (prov, ext) in &p.provider_ids {
        tx.conn()
            .execute(
                "INSERT INTO provider_ref(item_id, provider, external_id, fetched_at) VALUES (?1,?2,?3,?4) \
                 ON CONFLICT(item_id, provider) DO UPDATE SET external_id = excluded.external_id, fetched_at = excluded.fetched_at \
                 WHERE provider_ref.confidence IS NULL OR provider_ref.confidence < 1.0 OR provider_ref.external_id = excluded.external_id",
                params![idb(&item), prov.as_str(), ext, now],
            )
            .db()?;
    }
    if !p.provider_ids.is_empty() {
        crate::repo::versions::settle(tx, item)?;
    }
    if let Some(col) = &p.collection {
        let lib: Id = tx
            .conn()
            .query_row(
                "SELECT library_id FROM item WHERE id = ?1",
                [idb(&item)],
                |r| get_id(r, 0),
            )
            .db()?;
        let cid = find_or_make_collection(tx, lib, &col.tmdb_id, &col.name, now)?;
        let n: i64 = tx
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM collection_item WHERE collection_id = ?1",
                [idb(&cid)],
                |r| r.get(0),
            )
            .db()?;
        tx.conn()
            .execute(
                "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) VALUES (?1,?2,?3)",
                params![idb(&cid), idb(&item), n],
            )
            .db()?;
    }
    tx.conn()
        .execute(
            "UPDATE item SET metadata_at = ?2 WHERE id = ?1",
            params![idb(&item), now],
        )
        .db()?;
    if w.iter().any(|f| f == field::TAGS) {
        touch_below(tx, item)?;
    }
    tx.touch_item(item);
    Ok(w)
}

pub fn values(c: &Connection, item: Id, kind: &str) -> Result<Vec<String>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT value FROM item_value WHERE item_id = ?1 AND kind = ?2 ORDER BY rowid",
        )
        .db()?;
    stmt.query_map(params![idb(&item), kind], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// [`values`] for many items, one statement per chunk of 500; stored order inside each item.
pub fn values_many(
    c: &Connection,
    items: &[Id],
    kind: &str,
) -> Result<std::collections::HashMap<Id, Vec<String>>> {
    let mut out: std::collections::HashMap<Id, Vec<String>> = std::collections::HashMap::new();
    for chunk in items.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT item_id, value FROM item_value WHERE kind = ? AND item_id IN ({marks}) ORDER BY rowid"
            ))
            .db()?;
        let args = std::iter::once(rusqlite::types::Value::from(kind.to_owned()))
            .chain(chunk.iter().map(|i| idb(i).to_vec().into()))
            .collect::<Vec<rusqlite::types::Value>>();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok((get_id(r, 0)?, r.get::<_, String>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, v) = row.db()?;
            out.entry(id).or_default().push(v);
        }
    }
    Ok(out)
}

/// See `MetaRepo::album_track_genres`: one statement per chunk of 500 albums.
pub fn album_track_genres(
    c: &Connection,
    albums: &[Id],
) -> Result<std::collections::HashMap<Id, Vec<String>>> {
    let mut out: std::collections::HashMap<Id, Vec<String>> = std::collections::HashMap::new();
    for chunk in albums.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT t.parent_id, v.value FROM item t \
                 JOIN item_value v ON v.item_id = t.id AND v.kind = 'genre' \
                 WHERE t.kind = 'track' AND t.parent_id IN ({marks}) \
                 GROUP BY t.parent_id, v.value ORDER BY COUNT(*) DESC, MIN(v.rowid)"
            ))
            .db()?;
        let args: Vec<rusqlite::types::Value> =
            chunk.iter().map(|i| idb(i).to_vec().into()).collect();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok((get_id(r, 0)?, r.get::<_, String>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, v) = row.db()?;
            out.entry(id).or_default().push(v);
        }
    }
    Ok(out)
}

pub fn people_of(c: &Connection, item: Id) -> Result<Vec<PersonView>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT p.id, p.name, ip.kind, ip.role, p.tmdb_id FROM item_person ip JOIN person p ON p.id = ip.person_id \
             WHERE ip.item_id = ?1 ORDER BY ip.ord",
        )
        .db()?;
    stmt.query_map([idb(&item)], |r| {
        Ok(PersonView {
            person_id: get_id(r, 0)?,
            name: r.get(1)?,
            kind: r.get(2)?,
            role: r.get(3)?,
            tmdb_id: r.get(4)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn person_get(c: &Connection, id: Id) -> Result<Option<PersonRow>> {
    c.query_row(
        "SELECT id, name, overview, birth_date, tmdb_id FROM person WHERE id = ?1",
        [idb(&id)],
        |r| {
            Ok(PersonRow {
                id: get_id(r, 0)?,
                name: r.get(1)?,
                overview: r.get(2)?,
                birth_date: r.get(3)?,
                tmdb_id: r.get(4)?,
            })
        },
    )
    .optional()
    .db()
}

pub fn person_items(c: &Connection, person: Id) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT t.id FROM (SELECT ip.ord AS ord, CASE i.kind WHEN 'season' THEN i.parent_id \
                 WHEN 'episode' THEN CASE p.kind WHEN 'series' THEN p.id ELSE p.parent_id END \
                 ELSE i.id END AS id \
               FROM item_person ip JOIN item i ON i.id = ip.item_id LEFT JOIN item p ON p.id = i.parent_id \
               WHERE ip.person_id = ?1) t \
             WHERE t.id IS NOT NULL GROUP BY t.id ORDER BY MIN(t.ord), t.id",
        )
        .db()?;
    stmt.query_map([idb(&person)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()
}

pub fn persons(c: &Connection, term: &str, start: u32, limit: u32) -> Result<Vec<PersonRow>> {
    let like = format!(
        "%{}%",
        term.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut stmt = c
        .prepare_cached(
            "SELECT p.id, p.name, p.overview, p.birth_date, p.tmdb_id FROM person p \
             WHERE p.name LIKE ?1 ESCAPE '\\' AND EXISTS (SELECT 1 FROM item_person ip WHERE ip.person_id = p.id) \
             ORDER BY p.name COLLATE NOCASE, p.id LIMIT ?2 OFFSET ?3",
        )
        .db()?;
    stmt.query_map(params![like, i64::from(limit), i64::from(start)], |r| {
        Ok(PersonRow {
            id: get_id(r, 0)?,
            name: r.get(1)?,
            overview: r.get(2)?,
            birth_date: r.get(3)?,
            tmdb_id: r.get(4)?,
        })
    })
    .db()?
    .collect::<std::result::Result<Vec<_>, _>>()
    .db()
}

pub fn person_by_name(c: &Connection, name: &str) -> Result<Option<PersonRow>> {
    c.query_row(
        "SELECT id, name, overview, birth_date, tmdb_id FROM person WHERE name = ?1 COLLATE NOCASE ORDER BY id LIMIT 1",
        [name],
        |r| {
            Ok(PersonRow {
                id: get_id(r, 0)?,
                name: r.get(1)?,
                overview: r.get(2)?,
                birth_date: r.get(3)?,
                tmdb_id: r.get(4)?,
            })
        },
    )
    .optional()
    .db()
}

pub fn collection_members(c: &Connection, collection: Id) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT item_id FROM collection_item WHERE collection_id = ?1 ORDER BY ord")
        .db()?;
    stmt.query_map([idb(&collection)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()
}

/// The collections an item is in, A to Z.
pub fn collections_of(c: &Connection, item: Id) -> Result<Vec<(Id, String)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT i.id, i.title FROM collection_item ci JOIN item i ON i.id = ci.collection_id \
             WHERE ci.item_id = ?1 AND i.missing_since IS NULL ORDER BY i.sort_title, i.id",
        )
        .db()?;
    stmt.query_map([idb(&item)], |r| {
        Ok((get_id(r, 0)?, r.get::<_, String>(1)?))
    })
    .db()?
    .collect::<std::result::Result<Vec<_>, _>>()
    .db()
}

fn require_collection(c: &Connection, id: Id) -> Result<()> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM collection WHERE item_id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn create_collection(
    tx: &mut Tx<'_>,
    library: Id,
    name: &str,
    owner: Option<Id>,
    now: i64,
) -> Result<Id> {
    let id = new_id();
    let key = format!("collection:user:{id}");
    let c = tx.conn();
    c.execute(
        "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, confidence, added_at, modified_at) \
         VALUES (?1,?2,'collection',NULL,?3,?3,?4,?5,'strict',?6,?6)",
        params![idb(&id), idb(&library), key, name, name.to_lowercase(), now],
    )
    .db()?;
    c.execute(
        "INSERT INTO collection(item_id, source, owner_user_id) VALUES (?1,'user',?2)",
        params![idb(&id), owner.as_ref().map(idb)],
    )
    .db()?;
    tx.touch_item(id);
    Ok(id)
}

pub fn rename_collection(tx: &mut Tx<'_>, id: Id, name: &str, now: i64) -> Result<()> {
    require_collection(tx.conn(), id)?;
    tx.conn()
        .execute(
            "UPDATE item SET title = ?2, sort_title = ?3, modified_at = ?4 WHERE id = ?1",
            params![idb(&id), name, name.to_lowercase(), now],
        )
        .db()?;
    tx.touch_item(id);
    Ok(())
}

pub fn add_collection_items(tx: &mut Tx<'_>, id: Id, items: &[Id], now: i64) -> Result<u32> {
    require_collection(tx.conn(), id)?;
    let mut next: i64 = tx
        .conn()
        .query_row(
            "SELECT COALESCE(MAX(ord) + 1, 0) FROM collection_item WHERE collection_id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .db()?;
    let mut added = 0;
    for item in items {
        let n = tx
            .conn()
            .execute(
                "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) VALUES (?1,?2,?3)",
                params![idb(&id), idb(item), next],
            )
            .db()?;
        if n > 0 {
            next += 1;
            added += 1;
            tx.touch_item(*item);
        }
    }
    if added > 0 {
        tx.conn()
            .execute(
                "UPDATE item SET modified_at = ?2 WHERE id = ?1",
                params![idb(&id), now],
            )
            .db()?;
        tx.touch_item(id);
    }
    Ok(added)
}

pub fn remove_collection_items(tx: &mut Tx<'_>, id: Id, items: &[Id], now: i64) -> Result<u32> {
    require_collection(tx.conn(), id)?;
    let mut removed = 0;
    for item in items {
        let n = tx
            .conn()
            .execute(
                "DELETE FROM collection_item WHERE collection_id = ?1 AND item_id = ?2",
                params![idb(&id), idb(item)],
            )
            .db()?;
        if n > 0 {
            removed += 1;
            tx.touch_item(*item);
        }
    }
    if removed > 0 {
        tx.conn()
            .execute(
                "UPDATE item SET modified_at = ?2 WHERE id = ?1",
                params![idb(&id), now],
            )
            .db()?;
        tx.touch_item(id);
    }
    Ok(removed)
}

pub fn delete_collection(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    require_collection(tx.conn(), id)?;
    // Members change (they lose a collection), so they get a new rev too.
    let members = collection_members(tx.conn(), id)?;
    super::item::delete_items(tx, &[id], true)?;
    for m in members {
        tx.touch_item(m);
    }
    Ok(())
}

/// What was never filled first, the newest before the older: a title that just arrived does not wait
/// behind the first run over a whole library. A series and a season that were never filled come right
/// before what lies in them (an episode is matched through its series). Then the rest, longest ago
/// first.
pub fn pending(c: &Connection, kinds: &[&str], before: i64, limit: u32) -> Result<Vec<Id>> {
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    // The kind filter lives in the query: items of other kinds (tracks, collections) never get
    // metadata and would otherwise fill the window and starve the series behind them.
    let list = serde_json::to_string(kinds).map_err(|e| EngineError::Db(e.to_string()))?;
    let mut stmt = c
        .prepare_cached(
            "SELECT id, CASE WHEN metadata_at IS NULL THEN parent_id END FROM item \
             WHERE (metadata_at IS NULL OR metadata_at < ?1) AND missing_since IS NULL \
             AND kind IN (SELECT value FROM json_each(?2)) \
             ORDER BY COALESCE(metadata_at, 0), CASE WHEN metadata_at IS NULL THEN -rowid ELSE rowid END LIMIT ?3",
        )
        .db()?;
    let rows: Vec<(Id, Option<Id>)> = stmt
        .query_map(params![before, list, i64::from(limit)], |r| {
            Ok((get_id(r, 0)?, get_opt_id(r, 1)?))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    let mut above = c
        .prepare_cached(
            "SELECT parent_id FROM item WHERE id = ?1 AND metadata_at IS NULL AND missing_since IS NULL \
             AND kind IN (SELECT value FROM json_each(?2))",
        )
        .db()?;
    let mut out = Vec::with_capacity(rows.len());
    let mut seen: std::collections::HashSet<Id> = std::collections::HashSet::new();
    let mut filled: std::collections::HashSet<Id> = std::collections::HashSet::new();
    for (id, mut parent) in rows {
        if out.len() >= limit as usize {
            break;
        }
        if !seen.insert(id) {
            continue;
        }
        let mut line = vec![id];
        while let Some(p) = parent.filter(|p| !seen.contains(p) && !filled.contains(p)) {
            let found: Option<Option<Id>> = above
                .query_row(params![idb(&p), list], |r| get_opt_id(r, 0))
                .optional()
                .db()?;
            let Some(next) = found else {
                filled.insert(p);
                break;
            };
            seen.insert(p);
            line.push(p);
            parent = next;
        }
        out.extend(line.into_iter().rev());
    }
    out.truncate(limit as usize);
    Ok(out)
}

/// How many titles of a library count as what people see first: a row of the start page or the
/// first screen of the library.
const SEEN_FIRST: i64 = 40;

/// See [`engine_domain::MetaRepo::without_poster`]. The place of a title is counted among all of its
/// library, so it stays the same while the ones before it are filled.
pub fn without_poster(c: &Connection, before: i64, limit: u32) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached(
            "WITH watched AS ( \
               SELECT CASE WHEN i.kind = 'episode' THEN COALESCE(up.parent_id, i.parent_id) ELSE i.id END AS id, \
                      MAX(d.last_played_at) AS at \
               FROM user_item_data d JOIN item i ON i.content_key = d.content_key \
               LEFT JOIN item up ON up.id = i.parent_id AND up.kind = 'season' \
               WHERE d.last_played_at IS NOT NULL AND i.kind IN ('movie', 'episode') \
               GROUP BY 1 ORDER BY 2 DESC LIMIT ?3 \
             ), placed AS ( \
               SELECT id, kind, metadata_at, added_at, rowid AS n, \
                      ROW_NUMBER() OVER (PARTITION BY library_id ORDER BY added_at DESC, rowid DESC) AS new, \
                      ROW_NUMBER() OVER (PARTITION BY library_id ORDER BY sort_title, id) AS name \
               FROM item WHERE kind IN ('movie', 'series') AND missing_since IS NULL \
             ) \
             SELECT p.id FROM placed p LEFT JOIN watched w ON w.id = p.id \
             WHERE (p.metadata_at IS NULL OR p.metadata_at < ?1) \
             AND NOT EXISTS (SELECT 1 FROM image m WHERE m.owner_kind = 'item' AND m.owner_id = p.id \
                             AND m.kind IN ('primary', 'poster') AND m.source <> 'generated') \
             ORDER BY w.at IS NULL, w.at DESC, \
                      CASE WHEN new <= ?3 THEN new WHEN name <= ?3 THEN ?3 + name ELSE 3 * ?3 END, \
                      p.metadata_at IS NOT NULL, p.added_at DESC, p.n DESC \
             LIMIT ?2",
        )
        .db()?;
    stmt.query_map(params![before, i64::from(limit), SEEN_FIRST], |r| {
        get_id(r, 0)
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn set_locked(tx: &mut Tx<'_>, item: Id, fields: &[String]) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE item SET locked_fields = ?2 WHERE id = ?1",
            params![
                idb(&item),
                serde_json::to_string(fields).unwrap_or_else(|_| "[]".into())
            ],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    tx.touch_item(item);
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: Provider) {}

pub fn mark_stale(tx: &mut Tx<'_>, items: &[Id]) -> Result<()> {
    for id in items {
        let n = tx
            .conn()
            .execute(
                "UPDATE item SET metadata_at = NULL WHERE id = ?1",
                [idb(id)],
            )
            .db()?;
        if n > 0 {
            tx.touch_item(*id);
        }
    }
    Ok(())
}

/// How the scan names an artist (`engine-scan` keys): the identity of an artist is
/// `artist:<this>` whatever its title was renamed to.
fn artist_norm(s: &str) -> String {
    let lower = swiftly_naming::normalize_title(s).to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut space = true;
    for c in lower.chars() {
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_owned()
}

/// The artist item of this library with this name, made when there is none yet. An artist is
/// found by its title (what people see, also after a rename) or by its identity
/// (`artist:<norm>`, what the scan looks up), so a later scan never makes a second one.
fn artist_by_name(tx: &mut Tx<'_>, library: Id, name: &str, now: i64) -> Result<Id> {
    let want = artist_norm(name);
    if want.is_empty() {
        return Err(EngineError::invalid("albumArtist", "needs a name"));
    }
    let rows: Vec<(Id, String, String)> = {
        let mut st = tx
            .conn()
            .prepare_cached(
                "SELECT id, title, logical_key FROM item WHERE library_id = ?1 AND kind = 'artist' ORDER BY rowid",
            )
            .db()?;
        st.query_map([idb(&library)], |r| {
            Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?
    };
    let key = format!("artist:{want}");
    if let Some((id, _, _)) = rows
        .iter()
        // As written first: LiSA is not LISA.
        .find(|(_, t, _)| t == name.trim())
        .or_else(|| rows.iter().find(|(_, t, _)| artist_norm(t) == want))
        .or_else(|| rows.iter().find(|(_, _, k)| *k == key))
    {
        return Ok(*id);
    }
    let id = new_id();
    tx.conn()
        .execute(
            "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, confidence, added_at, modified_at) \
             VALUES (?1,?2,'artist',NULL,?3,?4,?5,?6,'strict',?7,?7)",
            params![
                idb(&id),
                idb(&library),
                format!("artist:{want}"),
                format!("name:artist:{want}"),
                name,
                want,
                now
            ],
        )
        .db()?;
    tx.conn()
        .execute("INSERT INTO artist(item_id) VALUES (?1)", [idb(&id)])
        .db()?;
    crate::repo::item::fts_refresh(tx.conn(), id)?;
    tx.touch_item(id);
    Ok(id)
}

/// The music fields of a hand edit (one transaction), locked together with what was locked.
pub fn edit_music(
    tx: &mut Tx<'_>,
    item: Id,
    e: &engine_domain::MusicFieldEdit,
) -> Result<Vec<String>> {
    let (kind, library, parent): (String, Id, Option<Id>) = tx
        .conn()
        .query_row(
            "SELECT kind, library_id, parent_id FROM item WHERE id = ?1",
            [idb(&item)],
            |r| Ok((r.get(0)?, get_id(r, 1)?, crate::sql::get_opt_id(r, 2)?)),
        )
        .optional()
        .db()?
        .ok_or(EngineError::NotFound)?;
    let mut written: Vec<String> = Vec::new();
    let now = tx.now();
    if let Some(name) = &e.album_artist {
        if kind != "album" {
            return Err(EngineError::invalid("albumArtist", "only an album has one"));
        }
        let artist = artist_by_name(tx, library, name, now)?;
        if parent != Some(artist) {
            tx.conn()
                .execute(
                    "UPDATE item SET parent_id = ?2 WHERE id = ?1",
                    params![idb(&item), idb(&artist)],
                )
                .db()?;
            if let Some(old) = parent {
                tx.touch_item(old);
            }
            tx.touch_item(artist);
            written.push(field::ALBUM_ARTIST.to_owned());
        }
    }
    if e.disc.is_some() || e.number.is_some() {
        if kind != "track" {
            return Err(EngineError::invalid("trackNumber", "only a track has one"));
        }
        if let Some(d) = e.disc {
            tx.conn()
                .execute(
                    "UPDATE track SET disc = ?2 WHERE item_id = ?1",
                    params![idb(&item), d],
                )
                .db()?;
            written.push(field::DISC.to_owned());
        }
        if let Some(n) = e.number {
            tx.conn()
                .execute(
                    "UPDATE track SET number = ?2 WHERE item_id = ?1",
                    params![idb(&item), n],
                )
                .db()?;
            written.push(field::TRACK_NUMBER.to_owned());
        }
    }
    let mut unlock: Vec<&str> = Vec::new();
    if let Some(a) = &e.track_artist {
        if kind != "track" {
            return Err(EngineError::invalid("trackArtist", "only a track has one"));
        }
        let a = a.trim();
        if a.is_empty() {
            tx.conn()
                .execute("DELETE FROM track_edit WHERE item_id = ?1", [idb(&item)])
                .db()?;
            unlock.push(field::TRACK_ARTIST);
        } else {
            tx.conn()
                .execute(
                    "INSERT INTO track_edit(item_id, artist) VALUES (?1, ?2) \
                     ON CONFLICT(item_id) DO UPDATE SET artist = excluded.artist",
                    params![idb(&item), a],
                )
                .db()?;
            written.push(field::TRACK_ARTIST.to_owned());
        }
    }
    if !written.is_empty() || !unlock.is_empty() {
        let mut all = locked(tx.conn(), item)?;
        all.retain(|f| !unlock.contains(&f.as_str()));
        for n in &written {
            if !all.contains(n) {
                all.push(n.clone());
            }
        }
        set_locked(tx, item, &all)?;
        tx.touch_item(item);
    }
    Ok(written)
}

/// An album and its tracks in the one transaction of the caller: any error undoes all of it.
pub fn edit_music_batch(
    tx: &mut Tx<'_>,
    steps: &[engine_domain::MusicEditStep],
    now: i64,
) -> Result<Vec<Vec<String>>> {
    let mut out = Vec::with_capacity(steps.len());
    for st in steps {
        let mut written = Vec::new();
        if !engine_domain::patch_fields(&st.patch).is_empty() {
            written = edit(tx, st.item, &st.patch, now)?;
        }
        if st.music != engine_domain::MusicFieldEdit::default() {
            written.append(&mut edit_music(tx, st.item, &st.music)?);
        }
        if let Some(want) = &st.locked {
            let mut set: Vec<String> = Vec::new();
            for f in want.iter().chain(&st.named) {
                if !set.contains(f) {
                    set.push(f.clone());
                }
            }
            let now_locked = locked(tx.conn(), st.item)?;
            let same = now_locked.len() == set.len() && set.iter().all(|f| now_locked.contains(f));
            if !same {
                set_locked(tx, st.item, &set)?;
                written.push("locked_fields".to_owned());
            }
        }
        out.push(written);
    }
    Ok(out)
}

pub fn track_artist_override(c: &Connection, item: Id) -> Result<Option<String>> {
    c.query_row(
        "SELECT artist FROM track_edit WHERE item_id = ?1",
        [idb(&item)],
        |r| r.get(0),
    )
    .optional()
    .db()
}
