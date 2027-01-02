//! The artists of a library that go by one name (`ItemRepo::namesakes`, `ItemRepo::settle_artist`).

use std::path::PathBuf;

use engine_domain::artist_profile::{ArtistProfileState, profile_key};
use engine_domain::meta::field;
use engine_domain::namesakes::{
    ArtistFix, Namesake, NamesakeSongs, Namesakes, artist_part, one_name,
};
use engine_domain::{Id, ImageOwner, MusicTags, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::repo::{image, item, misc};
use crate::sql::{DbResult, get_id, get_json, idb};
use crate::sync::Tx;

/// See `ItemRepo::namesakes`.
pub fn of_name(c: &Connection, library: Id, key: &str) -> Result<Namesakes> {
    let mut out = Namesakes::default();
    // `;` is the sign after `:`: every key that goes on behind the name.
    let mut stmt = c
        .prepare_cached(
            "SELECT i.id, i.logical_key, i.title, i.locked_fields, r.external_id, r.confidence FROM item i INDEXED BY item_lib_logical \
             LEFT JOIN provider_ref r ON r.item_id = i.id AND r.provider = 'musicbrainz_artist' \
             WHERE i.library_id = ?1 AND i.logical_key >= ?2 AND i.logical_key < ?2 || ';' \
             AND (i.logical_key = ?2 OR i.logical_key > ?2 || ':') \
             AND i.kind = 'artist' ORDER BY i.rowid",
        )
        .db()?;
    out.artists = stmt
        .query_map(params![idb(&library), key], |r| {
            let locked: Vec<String> = get_json(r, 3)?;
            let mbid: Option<String> = r.get(4)?;
            Ok(Namesake {
                id: get_id(r, 0)?,
                logical_key: r.get(1)?,
                title: r.get(2)?,
                title_locked: locked.iter().any(|f| f == field::TITLE),
                mbid: mbid.zip(Some(r.get(5)?)),
            })
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    // CROSS: from the artist down. Without statistics SQLite starts at every track there is.
    let mut stmt = c
        .prepare_cached(
            "SELECT d.path, al.title, m.probe_json, r.external_id FROM item al CROSS JOIN item t ON t.parent_id = al.id AND t.kind = 'track' \
             CROSS JOIN file f ON f.item_id = t.id JOIN dir d ON d.id = f.dir_id LEFT JOIN media_info m ON m.file_id = f.id \
             LEFT JOIN provider_ref r ON r.item_id = al.id AND r.provider = 'musicbrainz_album_artist' AND r.confidence < 1.0 \
             WHERE al.parent_id = ?1 AND al.kind = 'album' AND f.missing_since IS NULL",
        )
        .db()?;
    for (artist, a) in out.artists.iter().enumerate() {
        let rows = stmt
            .query_map([idb(&a.id)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .db()?;
        for row in rows {
            let (dir, album, json, looked_up) = row.db()?;
            let t: MusicTags = json
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default();
            let songs = NamesakeSongs {
                artist,
                dir: PathBuf::from(dir),
                album,
                looked_up,
                tags: MusicTags {
                    artist: t.artist,
                    album_artist: t.album_artist,
                    album: t.album,
                    mb_artist_id: t.mb_artist_id,
                    mb_album_artist_id: t.mb_album_artist_id,
                    mb_album_id: t.mb_album_id,
                    mb_release_group_id: t.mb_release_group_id,
                    compilation: t.compilation,
                    ..MusicTags::default()
                },
            };
            // Those of an album come one after the other.
            if out.songs.last() != Some(&songs) {
                out.songs.push(songs);
            }
        }
    }
    Ok(out)
}

/// See `ItemRepo::artist_parts`.
pub fn artist_parts(c: &Connection, library: Id) -> Result<Vec<String>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT substr(logical_key, 8) FROM item INDEXED BY item_lib_logical \
             WHERE library_id = ?1 AND logical_key >= 'artist:' AND logical_key < 'artist;' \
             AND kind = 'artist' ORDER BY rowid",
        )
        .db()?;
    stmt.query_map([idb(&library)], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// See `ItemRepo::artist_becomes`.
pub fn becomes(tx: &mut Tx<'_>, artist: Id, logical: &str, content: &str) -> Result<()> {
    let old: Option<String> = tx
        .conn()
        .query_row(
            "SELECT content_key FROM item WHERE id = ?1 AND kind = 'artist'",
            [idb(&artist)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    let Some(old) = old else {
        return Ok(());
    };
    tx.conn()
        .execute(
            "UPDATE item SET logical_key = ?2, content_key = ?3 WHERE id = ?1 AND NOT EXISTS ( \
             SELECT 1 FROM item o WHERE o.library_id = item.library_id AND o.logical_key = ?2)",
            params![idb(&artist), logical, content],
        )
        .db()?;
    // An entry of another library may go by the old key still.
    let shared: bool = tx
        .conn()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM item WHERE content_key = ?1 AND id <> ?2)",
            params![old, idb(&artist)],
            |r| r.get(0),
        )
        .db()?;
    item::merge_user_data(tx, &old, content, shared)?;
    tx.touch_item(artist);
    Ok(())
}

/// See `ItemRepo::settle_artist`.
pub fn settle(tx: &mut Tx<'_>, artist: Id, who: &ArtistFix) -> Result<bool> {
    type Old = (String, Vec<String>);
    let old: Option<Old> = tx
        .conn()
        .query_row(
            "SELECT title, locked_fields FROM item WHERE id = ?1 AND kind = 'artist'",
            [idb(&artist)],
            |r| Ok((r.get(0)?, get_json(r, 1)?)),
        )
        .optional()
        .db()?;
    let Some((title, locked)) = old else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(t) = who.title.as_ref().filter(|t| **t != title)
        && !locked.iter().any(|l| l == field::TITLE)
    {
        // Only how it is written differs: the sort title fits still.
        tx.conn()
            .execute(
                "UPDATE item SET title = ?2 WHERE id = ?1",
                params![idb(&artist), t],
            )
            .db()?;
        item::fts_refresh(tx.conn(), artist)?;
        changed = true;
    }
    let had: Option<(String, Option<f64>)> = tx
        .conn()
        .query_row(
            "SELECT external_id, confidence FROM provider_ref WHERE item_id = ?1 AND provider = 'musicbrainz_artist'",
            [idb(&artist)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .db()?;
    let by_hand = had.as_ref().is_some_and(|h| h.1.is_some_and(|c| c >= 1.0));
    if !by_hand && had != who.mbid {
        let now = tx.now();
        match &who.mbid {
            Some((id, confidence)) => tx.conn().execute(
                "INSERT INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) \
                 VALUES (?1, 'musicbrainz_artist', ?2, ?3, ?4) ON CONFLICT(item_id, provider) DO UPDATE SET \
                 external_id = excluded.external_id, confidence = excluded.confidence, fetched_at = excluded.fetched_at",
                params![idb(&artist), id, confidence, now],
            ),
            None => tx.conn().execute(
                "DELETE FROM provider_ref WHERE item_id = ?1 AND provider = 'musicbrainz_artist'",
                [idb(&artist)],
            ),
        }
        .db()?;
        let another = |id: &str| who.mbid.as_ref().is_none_or(|n| n.0 != id);
        if had.is_some_and(|h| another(&h.0)) {
            forget_profile(tx, artist)?;
        }
        changed = true;
    }
    if changed {
        join_later(tx, artist)?;
        tx.touch_item(artist);
    }
    Ok(changed)
}

/// The picture and the text that were fetched for an id the artist no longer has.
pub fn forget_profile(tx: &mut Tx<'_>, artist: Id) -> Result<()> {
    let key = profile_key(artist);
    let state: ArtistProfileState = misc::setting_get(tx.conn(), &key)?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if let Some(p) = &state.picture {
        for i in image::list(tx.conn(), ImageOwner::Item, artist)? {
            if i.source == "wikimedia" && i.tag == p.tag {
                image::delete_one(tx, ImageOwner::Item, artist, &i.kind, i.idx)?;
            }
        }
    }
    if let Some(filled) = &state.overview
        && tx
            .conn()
            .execute(
                "UPDATE item SET overview = NULL WHERE id = ?1 AND overview = ?2 \
                 AND NOT EXISTS (SELECT 1 FROM json_each(locked_fields) WHERE value = ?3)",
                params![idb(&artist), filled.text, field::OVERVIEW],
            )
            .db()?
            > 0
    {
        item::fts_refresh(tx.conn(), artist)?;
    }
    misc::setting_remove(tx, &key)
}

/// A lookup found that an artist without an id in the tags is one the library has under that name
/// already: the next scan reads the folders of both once more and files them under the one. The albums
/// keep whose they are, or a later scan would know no more than the tags say.
pub fn join_later(tx: &mut Tx<'_>, artist: Id) -> Result<()> {
    let of = |c: &Connection, sql: &str| -> Result<Vec<(Id, String, f64)>> {
        let mut stmt = c.prepare_cached(sql).db()?;
        stmt.query_map([idb(&artist)], |r| {
            Ok((
                get_id(r, 0)?,
                r.get(1)?,
                r.get::<_, Option<f64>>(2)?.unwrap_or(1.0),
            ))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
    };
    let name = |key: &str| one_name(artist_part(key.trim_start_matches("artist:")).0);
    let me = of(
        tx.conn(),
        "SELECT i.id, i.logical_key, r.confidence FROM item i JOIN provider_ref r ON r.item_id = i.id \
         AND r.provider = 'musicbrainz_artist' WHERE i.id = ?1",
    )?;
    let Some((_, key, confidence)) = me.first().filter(|m| m.2 < 1.0) else {
        return Ok(());
    };
    let others = of(
        tx.conn(),
        "SELECT other.id, other.logical_key, o.confidence FROM item me \
         JOIN provider_ref r ON r.item_id = me.id AND r.provider = 'musicbrainz_artist' \
         JOIN provider_ref o ON o.provider = r.provider AND o.external_id = r.external_id AND o.item_id <> me.id \
         JOIN item other ON other.id = o.item_id AND other.library_id = me.library_id AND other.kind = 'artist' \
         WHERE me.id = ?1 AND other.missing_since IS NULL",
    )?;
    let same: Vec<Id> = (others.iter())
        .filter(|o| name(&o.1) == name(key))
        .map(|o| o.0)
        .collect();
    if same.is_empty() {
        return Ok(());
    }
    let id: String = tx
        .conn()
        .query_row(
            "SELECT external_id FROM provider_ref WHERE item_id = ?1 AND provider = 'musicbrainz_artist'",
            [idb(&artist)],
            |r| r.get(0),
        )
        .db()?;
    for a in std::iter::once(artist).chain(same) {
        let albums: Vec<Id> = {
            let mut stmt = tx
                .conn()
                .prepare_cached("SELECT id FROM item WHERE parent_id = ?1 AND kind = 'album'")
                .db()?;
            stmt.query_map([idb(&a)], |r| get_id(r, 0))
                .db()?
                .collect::<std::result::Result<_, _>>()
                .db()?
        };
        for album in albums {
            album_is_by(tx, album, &id, *confidence)?;
        }
    }
    Ok(())
}

/// A lookup found whose an album is. The next scan reads its folders once more and files it there.
pub fn album_is_by(tx: &Tx<'_>, album: Id, artist: &str, confidence: f64) -> Result<()> {
    let now = tx.now();
    tx.conn()
        .prepare_cached(
            "INSERT INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) \
             VALUES (?1, 'musicbrainz_album_artist', ?2, ?3, ?4) \
             ON CONFLICT(item_id, provider) DO UPDATE SET external_id = excluded.external_id, \
             confidence = excluded.confidence, fetched_at = excluded.fetched_at WHERE provider_ref.confidence < 1.0",
        )
        .db()?
        .execute(params![idb(&album), artist, confidence, now])
        .db()?;
    tx.conn()
        .prepare_cached(
            "UPDATE dir SET fingerprint = ?2 WHERE fingerprint <> 0 \
             AND id IN (SELECT f.dir_id FROM item t JOIN file f ON f.item_id = t.id WHERE t.parent_id = ?1)",
        )
        .db()?
        .execute(params![idb(&album), engine_domain::READ_BY_OLDER_RULES])
        .db()?;
    Ok(())
}
