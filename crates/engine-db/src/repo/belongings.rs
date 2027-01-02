//! What people did with a song, an album or an artist stays with it when a scan files the song
//! elsewhere (`ItemRepo::songs_have_moved`, `ItemRepo::song_lives_on`).
//!
//! What hangs on them, and how it follows:
//!
//! | | hangs on | a song | an album or artist |
//! |---|---|---|---|
//! | heart, rating, plays, last played, position | `user_item_data.content_key` | [`key_changed`] | [`settle`] |
//! | place in a playlist | `playlist_entry.item_id`, `.content_key` | [`key_changed`], [`song_lives_on`] | - |
//! | history | `play_event.item_id` | [`song_lives_on`] | - |
//! | collection | `collection_item.item_id` | [`song_lives_on`] | [`settle`] |
//! | the request it came from | `provider_ref.item_id` | [`song_lives_on`] | [`settle`] |
//! | what somebody set by hand | `item.locked_fields`, `image` (source `user`) | [`song_lives_on`] | [`settle`] |
//! | follow | `artist_follow.artist_id` | - | [`settle`] |
//! | a message about it | `notice.item_id` | [`song_lives_on`] | [`settle`] |
//!
//! A song keeps its entry whenever its file can be told, so all but the keys stays by itself. What
//! is worked out from files or from the history (loudness, AcoustID, similar artists, songs heard
//! together) is worked out anew.

use std::collections::BTreeMap;

use engine_domain::namesakes::{SongKey, artist_part, one_name};
use engine_domain::{Id, ItemKind, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::repo::{item, userdata};
use crate::sql::{DbResult, get_enum, get_id, idb};
use crate::sync::Tx;

/// See `ItemRepo::songs_start_moving`. What a scan that was cut short left is counted to this one.
pub fn start(tx: &mut Tx<'_>, library: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM scan_mark WHERE library_id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM song_move WHERE library_id = ?1)",
            [idb(&library)],
        )
        .db()?;
    tx.conn()
        .execute(
            "INSERT OR IGNORE INTO scan_mark(library_id, item_row) SELECT ?1, COALESCE(MAX(rowid), 0) FROM item",
            [idb(&library)],
        )
        .db()?;
    Ok(())
}

/// A song or an album went from one parent to another. For a song: its artist may be another too.
pub fn went(tx: &Tx<'_>, library: Id, old: Id, new: Id) -> Result<()> {
    if old == new {
        return Ok(());
    }
    tx.conn()
        .prepare_cached(
            "INSERT OR IGNORE INTO song_move(library_id, old_id, new_id) SELECT ?1, ?2, ?3 \
             UNION ALL SELECT ?1, a.parent_id, b.parent_id FROM item a JOIN item b ON b.id = ?3 \
             WHERE a.id = ?2 AND a.parent_id IS NOT NULL AND b.parent_id IS NOT NULL AND a.parent_id <> b.parent_id",
        )
        .db()?
        .execute(params![idb(&library), idb(&old), idb(&new)])
        .db()?;
    Ok(())
}

/// A song, an album or an artist has another key from now on. Another entry with the old one (the
/// same song in another library) keeps what people did with it, and so does this one.
pub fn key_changed(tx: &mut Tx<'_>, id: Id, old: &str, new: &str) -> Result<()> {
    let shared = another_has(tx.conn(), id, old)?;
    item::merge_user_data(tx, old, new, shared)
}

fn another_has(c: &Connection, id: Id, key: &str) -> Result<bool> {
    c.prepare_cached("SELECT EXISTS (SELECT 1 FROM item WHERE content_key = ?1 AND id <> ?2)")
        .db()?
        .query_row(params![key, idb(&id)], |r| r.get(0))
        .db()
}

/// The places in playlists know the song by its key too, for the day its entry is made anew.
pub fn playlists_follow(tx: &Tx<'_>, id: Id, key: &str) -> Result<()> {
    tx.conn()
        .prepare_cached(
            "UPDATE playlist_entry SET content_key = ?2 WHERE item_id = ?1 AND content_key <> ?2",
        )
        .db()?
        .execute(params![idb(&id), key])
        .db()?;
    Ok(())
}

/// An album or an artist.
struct Entry {
    id: Id,
    row: i64,
    kind: ItemKind,
    key: String,
    /// What it is called, without who of that name.
    name: String,
    gone: bool,
}

fn entry(c: &Connection, id: Id) -> Result<Option<Entry>> {
    c.query_row(
        "SELECT rowid, kind, content_key, logical_key, NOT EXISTS ( \
           SELECT 1 FROM item t WHERE t.parent_id = item.id AND t.kind = 'track' AND t.missing_since IS NULL) \
         AND NOT EXISTS (SELECT 1 FROM item a JOIN item t ON t.parent_id = a.id \
           WHERE a.parent_id = item.id AND t.kind = 'track' AND t.missing_since IS NULL) \
         FROM item WHERE id = ?1 AND kind IN ('album', 'artist')",
        [idb(&id)],
        |r| {
            let (kind, logical): (ItemKind, String) = (get_enum(r, 1)?, r.get(3)?);
            let name = match kind {
                ItemKind::Artist => {
                    one_name(artist_part(logical.trim_start_matches("artist:")).0)
                }
                _ => one_name(logical.rsplit(':').next().unwrap_or_default()),
            };
            Ok(Entry {
                id,
                row: r.get(0)?,
                kind,
                key: r.get(2)?,
                name,
                gone: r.get(4)?,
            })
        },
    )
    .optional()
    .db()
}

/// See `ItemRepo::songs_have_moved`.
pub fn settle(tx: &mut Tx<'_>, library: Id) -> Result<()> {
    let mut from: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
    {
        let mut stmt = tx
            .conn()
            .prepare("SELECT old_id, new_id FROM song_move WHERE library_id = ?1")
            .db()?;
        let rows = stmt
            .query_map([idb(&library)], |r| Ok((get_id(r, 0)?, get_id(r, 1)?)))
            .db()?;
        for row in rows {
            let (old, new) = row.db()?;
            from.entry(old).or_default().push(new);
        }
    }
    let mark: i64 = tx
        .conn()
        .query_row(
            "SELECT item_row FROM scan_mark WHERE library_id = ?1",
            [idb(&library)],
            |r| r.get(0),
        )
        .optional()
        .db()?
        .unwrap_or(i64::MAX);
    for (old, new) in from {
        let Some(old) = entry(tx.conn(), old)? else {
            continue;
        };
        let mut to = Vec::new();
        for id in new {
            to.extend(entry(tx.conn(), id)?.filter(|n| !n.gone && n.kind == old.kind));
        }
        if old.gone {
            // A renamed album, and an artist with another part to the name ("Lisa", "Lisa Oribe").
            // The same songs under quite another artist are that artist's.
            let alike = |n: &Entry| match old.kind {
                ItemKind::Artist => n.name.contains(&old.name) || old.name.contains(&n.name),
                _ => true,
            };
            let called = to.iter().any(|n| n.name == old.name);
            if called {
                to.retain(|n| n.name == old.name);
            } else if to.len() != 1 || !alike(&to[0]) {
                continue;
            }
        } else {
            // Who was one is two. A song that only went to somebody who was there takes nothing along.
            to.retain(|n| n.row > mark && n.name == old.name);
        }
        if !to.is_empty() {
            hand_over(tx, library, &old, &to)?;
        }
    }
    for sql in [
        "DELETE FROM song_move WHERE library_id = ?1",
        "DELETE FROM scan_mark WHERE library_id = ?1",
    ] {
        tx.conn().execute(sql, [idb(&library)]).db()?;
    }
    Ok(())
}

/// Whether a person did anything with the songs of an album or artist, or with albums that are no
/// part of the move themselves.
fn heard(c: &Connection, library: Id, user: Id, of: Id) -> Result<bool> {
    c.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM ( \
           SELECT id, content_key, kind FROM item WHERE parent_id = ?3 AND missing_since IS NULL \
           UNION ALL SELECT t.id, t.content_key, t.kind FROM item a JOIN item t ON t.parent_id = a.id \
             WHERE a.parent_id = ?3 AND t.missing_since IS NULL) i \
         JOIN user_item_data d ON d.user_id = ?2 AND d.content_key = i.content_key \
         WHERE (d.is_favorite <> 0 OR d.rating IS NOT NULL OR d.played <> 0 OR d.play_count > 0) \
         AND (i.kind = 'track' OR NOT EXISTS (SELECT 1 FROM song_move m WHERE m.library_id = ?1 \
             AND (m.old_id = i.id OR m.new_id = i.id))))",
    )
    .db()?
    .query_row(params![idb(&library), idb(&user), idb(&of)], |r| r.get(0))
    .db()
}

/// What hung on `old` goes to `to`. Unless `old` is gone it is one of those who may have been meant.
fn hand_over(tx: &mut Tx<'_>, library: Id, old: &Entry, to: &[Entry]) -> Result<()> {
    let users: Vec<Id> = {
        let mut stmt = tx
            .conn()
            .prepare_cached(
                "SELECT user_id FROM user_item_data WHERE content_key = ?1 \
                 UNION SELECT user_id FROM artist_follow WHERE artist_id = ?2",
            )
            .db()?;
        stmt.query_map(params![old.key, idb(&old.id)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    let shared = another_has(tx.conn(), old.id, &old.key)?;
    for user in users {
        let mut meant = Vec::new();
        for n in to {
            if heard(tx.conn(), library, user, n.id)? {
                meant.push(n);
            }
        }
        let here = !old.gone && heard(tx.conn(), library, user, old.id)?;
        let nobody_knows = meant.is_empty() && !here;
        if nobody_knows {
            meant = to.iter().collect();
        }
        let stays = !old.gone && (here || nobody_knows);
        if let Some(d) = userdata::get(tx.conn(), user, &old.key)? {
            for n in meant.iter().filter(|n| n.key != old.key) {
                let mut mine = d.clone();
                mine.content_key.clone_from(&n.key);
                let all = match userdata::get(tx.conn(), user, &n.key)? {
                    Some(there) => item::merged_data(&there, &mine),
                    None => mine,
                };
                userdata::set(tx, &all)?;
            }
            if !stays && !shared && !meant.is_empty() {
                tx.conn()
                    .execute(
                        "DELETE FROM user_item_data WHERE user_id = ?1 AND content_key = ?2",
                        params![idb(&user), old.key],
                    )
                    .db()?;
                tx.touch_user_data(user, &old.key);
            }
        }
        for n in &meant {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO artist_follow(user_id, artist_id, created_at) \
                     SELECT user_id, ?3, created_at FROM artist_follow WHERE user_id = ?1 AND artist_id = ?2",
                    params![idb(&user), idb(&old.id), idb(&n.id)],
                )
                .db()?;
        }
        if !stays && !meant.is_empty() {
            tx.conn()
                .execute(
                    "DELETE FROM artist_follow WHERE user_id = ?1 AND artist_id = ?2",
                    params![idb(&user), idb(&old.id)],
                )
                .db()?;
        }
    }
    for n in to {
        collections_follow(tx, old.id, n.id)?;
        tx.touch_item(n.id);
    }
    if old.gone
        && let [n] = to
    {
        for sql in [
            "DELETE FROM collection_item WHERE item_id = ?1 AND ?2 IS NOT NULL",
            "UPDATE notice SET item_id = ?2 WHERE item_id = ?1",
        ] {
            tx.conn()
                .execute(sql, params![idb(&old.id), idb(&n.id)])
                .db()?;
        }
        made_by_hand_follows(tx, old.id, n.id)?;
        // Nothing is under it and nothing hangs on it: an empty second "Beyoncé" in the search is no
        // use to anybody. What still has its address is led on.
        let empty: bool = tx
            .conn()
            .query_row(
                "SELECT NOT EXISTS (SELECT 1 FROM item WHERE parent_id = ?1)",
                [idb(&old.id)],
                |r| r.get(0),
            )
            .db()?;
        if empty {
            super::item::delete_items(tx, &[old.id], true)?;
            let at = tx.now();
            super::item::add_redirect(tx, old.id, n.id, "merged", at)?;
        }
    }
    Ok(())
}

fn collections_follow(tx: &Tx<'_>, old: Id, new: Id) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) \
             SELECT collection_id, ?2, ord FROM collection_item WHERE item_id = ?1",
            params![idb(&old), idb(&new)],
        )
        .db()?;
    Ok(())
}

/// What somebody set by hand, and what a request or a lookup knows the entry by. What the new entry
/// has of its own stays. Who the artist is goes by the files, never by who it was before.
fn made_by_hand_follows(tx: &mut Tx<'_>, old: Id, new: Id) -> Result<()> {
    for sql in [
        "INSERT OR IGNORE INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) \
         SELECT ?2, provider, external_id, confidence, fetched_at FROM provider_ref \
         WHERE item_id = ?1 AND confidence IS NOT NULL AND provider NOT IN ('musicbrainz_artist', 'musicbrainz_album_artist')",
        "UPDATE image SET owner_id = ?2 WHERE owner_kind = 'item' AND owner_id = ?1 AND source IN ('user', 'upload') \
         AND NOT EXISTS (SELECT 1 FROM image o WHERE o.owner_kind = 'item' AND o.owner_id = ?2 \
             AND o.kind = image.kind AND o.idx = image.idx)",
        "UPDATE item SET (overview, locked_fields) = (SELECT o.overview, json_insert(item.locked_fields, '$[#]', 'overview') \
             FROM item o WHERE o.id = ?1) \
         WHERE id = ?2 AND NOT EXISTS (SELECT 1 FROM json_each(item.locked_fields) WHERE value = 'overview') \
         AND EXISTS (SELECT 1 FROM item o, json_each(o.locked_fields) l WHERE o.id = ?1 AND l.value = 'overview')",
    ] {
        tx.conn().execute(sql, params![idb(&old), idb(&new)]).db()?;
    }
    item::fts_refresh(tx.conn(), new)?;
    tx.touch_item(new);
    Ok(())
}

/// The same song of the same album in another file, for a song whose file is gone.
pub fn twin(c: &Connection, gone: Id) -> Result<Option<Id>> {
    let row: Option<(Id, String, bool)> = c
        .query_row(
            "SELECT library_id, logical_key, EXISTS (SELECT 1 FROM file f WHERE f.item_id = item.id \
             AND f.missing_since IS NULL) FROM item WHERE id = ?1 AND kind = 'track'",
            [idb(&gone)],
            |r| Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .db()?;
    let Some((library, logical, live)) = row else {
        return Ok(None);
    };
    let Some(me) = SongKey::parse(&logical).filter(|_| !live) else {
        return Ok(None);
    };
    let first = format!("track:name:track:name:album:{}:", me.artist);
    // `;` is the sign after `:`.
    let behind = format!("track:name:track:name:album:{};", me.artist);
    let songs: Vec<(Id, String)> = {
        let mut stmt = c
            .prepare_cached(
                "SELECT id, logical_key FROM item INDEXED BY item_lib_logical \
                 WHERE library_id = ?1 AND logical_key >= ?2 AND logical_key < ?3 AND id <> ?4 AND kind = 'track' \
                 AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = item.id AND f.missing_since IS NULL) ORDER BY rowid",
            )
            .db()?;
        stmt.query_map(params![idb(&library), first, behind, idb(&gone)], |r| {
            Ok((get_id(r, 0)?, r.get(1)?))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?
    };
    let same =
        |k: &SongKey<'_>| (k.album, k.disc, k.no, k.title) == (me.album, me.disc, me.no, me.title);
    let twins: Vec<(Option<&str>, Id)> = songs
        .iter()
        .filter_map(|(id, logical)| {
            let k = SongKey::parse(logical).filter(same)?;
            Some((k.which, *id))
        })
        .collect();
    // Of the same artist, or of the only other one of that name who has it.
    let own = twins.iter().find(|t| t.0 == me.which);
    Ok(own
        .or(match &twins[..] {
            [one] => Some(one),
            _ => None,
        })
        .map(|t| t.1))
}

/// See `ItemRepo::song_lives_on`: all that hung on `gone` hangs on `new`, its [`twin`], from now on.
pub fn song_lives_on(tx: &mut Tx<'_>, gone: Id, new: Id) -> Result<Option<Id>> {
    let key = |c: &Connection, id: Id| -> Result<Option<String>> {
        c.query_row(
            "SELECT content_key FROM item WHERE id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .optional()
        .db()
    };
    let (Some(old_key), Some(new_key)) = (key(tx.conn(), gone)?, key(tx.conn(), new)?) else {
        return Ok(None);
    };
    key_changed(tx, gone, &old_key, &new_key)?;
    collections_follow(tx, gone, new)?;
    for sql in [
        "UPDATE playlist_entry SET item_id = ?2 WHERE item_id = ?1",
        "UPDATE play_event SET item_id = ?2 WHERE item_id = ?1",
        "UPDATE notice SET item_id = ?2 WHERE item_id = ?1",
        "DELETE FROM collection_item WHERE item_id = ?1 AND ?2 IS NOT NULL",
        "INSERT OR IGNORE INTO track_edit(item_id, artist) SELECT ?2, artist FROM track_edit WHERE item_id = ?1",
        "UPDATE track SET (disc, number) = (SELECT o.disc, o.number FROM track o WHERE o.item_id = ?1) \
         WHERE item_id = ?2 AND EXISTS (SELECT 1 FROM item o, json_each(o.locked_fields) l \
             WHERE o.id = ?1 AND l.value IN ('disc', 'track_number')) \
         AND (SELECT locked_fields FROM item WHERE id = ?2) = '[]'",
        "UPDATE item SET (title, sort_title, year, overview, locked_fields) = \
             (SELECT o.title, o.sort_title, o.year, o.overview, o.locked_fields FROM item o WHERE o.id = ?1) \
         WHERE id = ?2 AND locked_fields = '[]' AND (SELECT locked_fields FROM item WHERE id = ?1) <> '[]'",
    ] {
        tx.conn()
            .execute(sql, params![idb(&gone), idb(&new)])
            .db()?;
    }
    playlists_follow(tx, new, &new_key)?;
    made_by_hand_follows(tx, gone, new)?;
    Ok(Some(new))
}
