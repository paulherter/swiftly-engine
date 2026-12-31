//! Versions of a film in folders of their own ("Film (2009)" and "Film (2009) 4K"): entries of one
//! library with the same number at TMDB or IMDb. They stay entries of their own; what makes them
//! one title is read from the numbers each time, so another number takes them apart again.
//!
//! What a person watched belongs to a content key. Versions share one, and so do entries of the same
//! name in other libraries, as they did before. Each keeps the key it has by itself
//! ([`own_setting`]) and what was marked before (`before:<id>` rows), for the day one of them turns
//! out to be another film.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_domain::{Id, ItemKind, Result, UserItemData};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::repo::{item, misc, userdata};
use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

/// More than this many entries with one number are no versions but a wrong match.
const MOST: usize = 50;

/// Name of the setting with the content key a joined film has by itself.
fn own_setting(id: Id) -> String {
    format!("version_key:{id}")
}

fn before_key(id: Id) -> String {
    format!("before:{id}")
}

/// Films of the library of `id` with one of its numbers, and the numbers of `id` at TMDB.
fn step(c: &Connection, id: Id) -> Result<(Vec<Id>, Option<String>)> {
    let mut stmt = c
        .prepare_cached(
            "SELECT DISTINCT b.item_id FROM provider_ref a \
             JOIN provider_ref b ON b.provider = a.provider AND b.external_id = a.external_id AND b.item_id <> a.item_id \
             JOIN item i ON i.id = a.item_id JOIN item j ON j.id = b.item_id \
             WHERE a.item_id = ?1 AND a.provider IN ('tmdb', 'imdb') AND i.kind = 'movie' AND j.kind = 'movie' \
             AND i.library_id = j.library_id",
        )
        .db()?;
    let near = stmt
        .query_map([idb(&id)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok((near, number(c, id, "tmdb")?))
}

fn number(c: &Connection, id: Id, provider: &str) -> Result<Option<String>> {
    c.prepare_cached("SELECT external_id FROM provider_ref WHERE item_id = ?1 AND provider = ?2")
        .db()?
        .query_row(params![idb(&id), provider], |r| r.get(0))
        .optional()
        .db()
}

/// The other versions of the film `id`, also the ones that are missing right now. Never by name.
/// Two films with different numbers at TMDB are two films, whatever IMDb says: then only those with
/// the number of `id` count, and none when it has no number there.
pub fn others(c: &Connection, id: Id) -> Result<Vec<Id>> {
    let mut tmdb: HashMap<Id, Option<String>> = HashMap::new();
    let mut open = vec![id];
    while let Some(x) = open.pop() {
        if tmdb.contains_key(&x) {
            continue;
        }
        let (near, no) = step(c, x)?;
        tmdb.insert(x, no);
        if tmdb.len() > MOST {
            return Ok(Vec::new());
        }
        open.extend(near);
    }
    let numbers: HashSet<&String> = tmdb.values().flatten().collect();
    let mine = tmdb.get(&id).cloned().flatten();
    let mut out: Vec<Id> = if numbers.len() > 1 {
        let same = |no: &Option<String>| mine.is_some() && *no == mine;
        (tmdb.iter())
            .filter(|(_, no)| same(no))
            .map(|(x, _)| *x)
            .collect()
    } else {
        tmdb.keys().copied().collect()
    };
    out.retain(|x| *x != id);
    out.sort_unstable();
    Ok(out)
}

/// [`others`] for a page of a list; films without another version are left out.
pub fn others_many(c: &Connection, ids: &[Id]) -> Result<HashMap<Id, Vec<Id>>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT DISTINCT a.item_id FROM provider_ref a \
                 JOIN provider_ref b ON b.provider = a.provider AND b.external_id = a.external_id AND b.item_id <> a.item_id \
                 JOIN item i ON i.id = a.item_id JOIN item j ON j.id = b.item_id \
                 WHERE a.item_id IN ({marks}) AND a.provider IN ('tmdb', 'imdb') AND i.kind = 'movie' AND j.kind = 'movie' \
                 AND i.library_id = j.library_id"
            ))
            .db()?;
        let hits: Vec<Id> = stmt
            .query_map(
                rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec())),
                |r| get_id(r, 0),
            )
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        for id in hits {
            let o = others(c, id)?;
            if !o.is_empty() {
                out.insert(id, o);
            }
        }
    }
    Ok(out)
}

/// The key a joined film has by itself; `None` for one that stands alone.
pub fn own_key(c: &Connection, id: Id) -> Result<Option<String>> {
    Ok(misc::setting_get(c, &own_setting(id))?.and_then(|v| v.as_str().map(str::to_owned)))
}

/// A scan read another name: that is the key the film has by itself from now on.
pub fn set_own_key(tx: &mut Tx<'_>, id: Id, key: &str) -> Result<()> {
    let now = tx.now();
    misc::setting_set(tx, &own_setting(id), &Value::String(key.to_owned()), now)
}

fn key_of(c: &Connection, id: Id) -> Result<Option<String>> {
    c.query_row(
        "SELECT content_key FROM item WHERE id = ?1 AND kind = ?2",
        params![idb(&id), ItemKind::Movie.as_str()],
        |r| r.get(0),
    )
    .optional()
    .db()
}

fn users_of(c: &Connection, key: &str) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT user_id FROM user_item_data WHERE content_key = ?1")
        .db()?;
    stmt.query_map([key], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

fn holders(c: &Connection, key: &str) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT id FROM item WHERE content_key = ?1")
        .db()?;
    stmt.query_map([key], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

fn set_key(tx: &mut Tx<'_>, id: Id, key: &str) -> Result<()> {
    for sql in [
        "UPDATE item SET content_key = ?2 WHERE id = ?1",
        "UPDATE playlist_entry SET content_key = ?2 WHERE item_id = ?1",
    ] {
        tx.conn().execute(sql, params![idb(&id), key]).db()?;
    }
    tx.touch_item(id);
    Ok(())
}

/// Forgets that `id` was joined.
pub fn forget(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    misc::setting_remove(tx, &own_setting(id))?;
    tx.conn()
        .execute(
            "DELETE FROM user_item_data WHERE content_key = ?1",
            [before_key(id)],
        )
        .db()?;
    Ok(())
}

/// The key `id` has by itself, joined or not.
fn natural(c: &Connection, id: Id) -> Result<Option<String>> {
    match own_key(c, id)? {
        Some(k) => Ok(Some(k)),
        None => key_of(c, id),
    }
}

/// Films that have `key` by themselves.
fn named(c: &Connection, key: &str) -> Result<Vec<Id>> {
    let mut out = holders(c, key)?;
    let mut stmt = c
        .prepare_cached(
            "SELECT key FROM setting WHERE key >= 'version_key:' AND key < 'version_key;' AND value = ?1",
        )
        .db()?;
    let joined: Vec<String> = stmt
        .query_map([Value::String(key.to_owned()).to_string()], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    out.extend(
        joined
            .iter()
            .filter_map(|k| Id::from_hex(k.strip_prefix("version_key:")?).ok()),
    );
    Ok(out)
}

/// Everything that shares what is watched with the film `id`, itself included: its versions, and
/// films of the same name in any library whose number at TMDB does not say otherwise.
fn kin(c: &Connection, id: Id) -> Result<Vec<Id>> {
    let mut tmdb: BTreeMap<Id, Option<String>> = BTreeMap::new();
    let mut open = vec![id];
    while let Some(x) = open.pop() {
        if tmdb.contains_key(&x) {
            continue;
        }
        let Some(name) = natural(c, x)? else { continue };
        let (near, no) = step(c, x)?;
        for y in named(c, &name)? {
            if key_of(c, y)?.is_none() {
                continue;
            }
            let other = number(c, y, "tmdb")?;
            if no.is_none() || other.is_none() || no == other {
                open.push(y);
            }
        }
        tmdb.insert(x, no);
        if tmdb.len() > MOST {
            return Ok(vec![id]);
        }
        open.extend(near);
    }
    let numbers: HashSet<&String> = tmdb.values().flatten().collect();
    if numbers.len() < 2 {
        return Ok(tmdb.into_keys().collect());
    }
    // Two films behind one name or one IMDb number: TMDB decides, and those without a number there
    // share with their namesakes only.
    let mine = tmdb.get(&id).cloned().flatten();
    let name = natural(c, id)?;
    let mut out = Vec::new();
    for (x, no) in tmdb {
        if no == mine && (mine.is_some() || natural(c, x)? == name) {
            out.push(x);
        }
    }
    Ok(out)
}

/// The key `films` share: their own when it is one, else the one of their number.
fn key_for(c: &Connection, films: &[Id]) -> Result<Option<String>> {
    let mut names = BTreeSet::new();
    for id in films {
        names.extend(natural(c, *id)?);
    }
    if names.len() > 1 {
        for (provider, prefix) in [("tmdb", "tmdb:movie:"), ("imdb", "imdb:")] {
            let mut numbers = BTreeSet::new();
            for id in films {
                numbers.extend(number(c, *id, provider)?);
            }
            if let Some(n) = numbers.first() {
                return Ok(Some(format!("{prefix}{n}")));
            }
        }
    }
    Ok(names.into_iter().next())
}

/// One film while [`regroup`] works.
struct Film {
    id: Id,
    /// The key it has, and the one it gets.
    key: String,
    target: String,
    own: String,
    was_joined: bool,
    joined: bool,
}

/// After a number of the film `id` changed, or it came in: joins it with its versions or takes it
/// apart from the ones that are none any more. Nothing happens for any other item.
pub fn settle(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    regroup(tx, vec![id], Some(id))
}

/// Gives every film near `open` the key it shares by what is known now, and each key what belongs
/// to it. `moved`: the film whose number changed. It gets back what it had before it was joined;
/// what was watched since stays with the others. Without one (an entry was deleted) all keep all.
fn regroup(tx: &mut Tx<'_>, mut open: Vec<Id>, moved: Option<Id>) -> Result<()> {
    let mut films: BTreeMap<Id, Film> = BTreeMap::new();
    while let Some(id) = open.pop() {
        if films.contains_key(&id) {
            continue;
        }
        let c = tx.conn();
        let Some(key) = key_of(c, id)? else { continue };
        let near = kin(c, id)?;
        let target = key_for(c, &near)?.unwrap_or_else(|| key.clone());
        let own = own_key(c, id)?;
        open.extend(near);
        open.extend(holders(c, &key)?);
        open.extend(holders(c, &target)?);
        let film = Film {
            id,
            was_joined: own.is_some(),
            own: own.unwrap_or_else(|| key.clone()),
            key,
            target,
            joined: false,
        };
        films.insert(id, film);
    }
    let mut films: Vec<Film> = films.into_values().collect();
    let mixed: HashSet<String> = (films.iter())
        .filter(|f| f.own != f.target)
        .map(|f| f.target.clone())
        .collect();
    for f in &mut films {
        f.joined = mixed.contains(&f.target);
    }
    if (films.iter()).all(|f| f.key == f.target && f.joined == f.was_joined) {
        return Ok(());
    }
    let old: BTreeSet<&str> = films.iter().map(|f| f.key.as_str()).collect();
    let new: BTreeSet<&str> = films.iter().map(|f| f.target.as_str()).collect();
    let mut users = Vec::new();
    for k in old.union(&new) {
        users.extend(users_of(tx.conn(), k)?);
    }
    for f in &films {
        users.extend(users_of(tx.conn(), &before_key(f.id))?);
    }
    users.sort_unstable();
    users.dedup();
    for user in users {
        share_out(tx, user, &films, &old, &new, moved)?;
    }
    for f in &films {
        if f.key != f.target {
            set_key(tx, f.id, &f.target)?;
        }
        if f.joined && !f.was_joined {
            set_own_key(tx, f.id, &f.own)?;
        } else if !f.joined && f.was_joined {
            forget(tx, f.id)?;
        }
    }
    Ok(())
}

/// What one person marked, from the old keys to the new ones. Everything is worked out before the
/// first row is written or removed.
fn share_out(
    tx: &mut Tx<'_>,
    user: Id,
    films: &[Film],
    old: &BTreeSet<&str>,
    new: &BTreeSet<&str>,
    moved: Option<Id>,
) -> Result<()> {
    let mut has: HashMap<&str, UserItemData> = HashMap::new();
    for k in old.union(new) {
        if let Some(d) = userdata::get(tx.conn(), user, k)? {
            has.insert(*k, d);
        }
    }
    let mut before: HashMap<Id, UserItemData> = HashMap::new();
    for f in films.iter().filter(|f| f.was_joined) {
        if let Some(d) = userdata::get(tx.conn(), user, &before_key(f.id))? {
            before.insert(f.id, d);
        }
    }
    // The rows from before carry the time of the shared one: another time, and somebody went on.
    let went_on = |k: &str| {
        has.get(k).is_some_and(|d| {
            (films.iter())
                .filter(|f| f.key == k && f.was_joined)
                .any(|f| {
                    before
                        .get(&f.id)
                        .is_none_or(|b| b.updated_at != d.updated_at)
                })
        })
    };
    let mut rows: Vec<UserItemData> = Vec::new();
    for t in new {
        let group: Vec<&Film> = films.iter().filter(|f| f.target == *t).collect();
        let from: BTreeSet<&str> = group.iter().map(|f| f.key.as_str()).collect();
        let mut sum: Option<UserItemData> = None;
        let mut add = |d: Option<&UserItemData>| {
            if let Some(d) = d {
                sum = Some(match sum.take() {
                    Some(s) => item::merged_data(&s, d),
                    None => d.clone(),
                });
            }
        };
        // Whether the films with the key `k` in this group take along all it has.
        let whole = |k: &str| {
            let left = films.iter().any(|f| f.key == k && f.target != *t);
            let joined = films.iter().any(|f| f.key == k && f.was_joined);
            let leaver = group.iter().any(|f| f.key == k && Some(f.id) == moved);
            !left || !joined || moved.is_none() || (went_on(k) && !leaver)
        };
        for k in &from {
            if whole(k) {
                add(has.get(k));
            } else {
                for f in group.iter().filter(|f| f.key == *k) {
                    add(before.get(&f.id));
                }
            }
        }
        // Marks of a film that is gone and comes back.
        if !old.contains(t) {
            add(has.get(t));
        }
        let stamp = sum.as_ref().map_or(0, |d| d.updated_at);
        for f in group.iter().filter(|f| f.joined) {
            let k = f.key.as_str();
            let mut b = match before.get(&f.id) {
                // Others come in: what was watched so far belongs to who was there.
                Some(_) if from.len() > 1 && whole(k) && went_on(k) => has.get(k).cloned(),
                Some(b) if whole(k) && went_on(k) => {
                    rows.push(b.clone());
                    continue;
                }
                Some(b) => Some(b.clone()),
                None if f.was_joined && whole(k) && from.len() == 1 => continue,
                None => has.get(k).cloned(),
            }
            .unwrap_or_else(|| UserItemData::new(user, String::new(), 0));
            b.content_key = before_key(f.id);
            b.updated_at = stamp;
            rows.push(b);
        }
        match sum {
            Some(mut d) => {
                d.content_key = (*t).to_owned();
                if has.get(t) != Some(&d) {
                    rows.push(d);
                }
            }
            // Only the film that left had something.
            None if has.get(t).is_some_and(|d| !is_blank(d)) => {
                rows.push(UserItemData::new(user, (*t).to_owned(), tx.now()));
            }
            None => {}
        }
    }
    for d in &rows {
        userdata::set(tx, d)?;
    }
    for k in old.difference(new) {
        if has.contains_key(k) {
            tx.conn()
                .execute(
                    "DELETE FROM user_item_data WHERE user_id = ?1 AND content_key = ?2",
                    params![idb(&user), k],
                )
                .db()?;
        }
        tx.touch_user_data(user, k);
    }
    for k in new {
        tx.touch_user_data(user, k);
    }
    Ok(())
}

/// Nothing marked: the row only says that there was none.
fn is_blank(d: &UserItemData) -> bool {
    !d.played
        && d.play_count == 0
        && d.position_ms == 0
        && !d.is_favorite
        && d.rating.is_none()
        && d.last_played_at.is_none()
}

/// The films `doomed` are about to be deleted for good. A version that stays takes over their
/// places in collections and the way to them, and keeps what was watched.
pub fn before_delete(tx: &mut Tx<'_>, doomed: &[Id]) -> Result<Leaving> {
    let mut stay = Vec::new();
    let mut keys = Vec::new();
    for id in doomed {
        if let (Some(own), Some(key)) = (own_key(tx.conn(), *id)?, key_of(tx.conn(), *id)?) {
            let mut same = holders(tx.conn(), &key)?;
            same.retain(|x| !doomed.contains(x));
            stay.extend(same);
            keys.push((key, own));
        }
        let mut left = others(tx.conn(), *id)?;
        left.retain(|x| !doomed.contains(x));
        if left.is_empty() {
            continue;
        }
        let missing = |x: Id| -> Result<bool> {
            tx.conn()
                .query_row(
                    "SELECT missing_since IS NOT NULL FROM item WHERE id = ?1",
                    [idb(&x)],
                    |r| r.get(0),
                )
                .db()
        };
        let mut live = left[0];
        for x in &left {
            if !missing(*x)? {
                live = *x;
                break;
            }
        }
        tx.conn()
            .execute(
                "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) \
                 SELECT collection_id, ?1, ord FROM collection_item WHERE item_id = ?2",
                params![idb(&live), idb(id)],
            )
            .db()?;
        // Whoever moved it said where to already.
        let led: bool = tx
            .conn()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM item_redirect WHERE old_id = ?1)",
                [idb(id)],
                |r| r.get(0),
            )
            .db()?;
        if !led {
            let now = tx.now();
            item::add_redirect(tx, *id, live, "version", now)?;
        }
        stay.extend(left);
    }
    stay.sort_unstable();
    stay.dedup();
    Ok(Leaving { stay, keys })
}

/// What [`before_delete`] leaves to [`after_delete`].
pub struct Leaving {
    /// Films that shared a key with the deleted ones.
    stay: Vec<Id>,
    /// The shared key of a deleted film and the one it has by itself.
    keys: Vec<(String, String)>,
}

/// After the deletion: the rows of `doomed` that only joined films have, and a film that stands
/// alone now is an ordinary one again.
pub fn after_delete(tx: &mut Tx<'_>, doomed: &[Id], left: Leaving) -> Result<()> {
    for id in doomed {
        forget(tx, *id)?;
    }
    // Nobody is left: marks wait under the name of the film, where it finds them when it is back.
    for (key, own) in left.keys {
        if holders(tx.conn(), &key)?.is_empty() {
            item::merge_user_data(tx, &key, &own, true)?;
        }
    }
    regroup(tx, left.stay, None)
}
