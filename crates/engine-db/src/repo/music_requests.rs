//! Music requests (`music_request`). Static SQL, bound values only.

use engine_domain::music_requests::{
    AlbumHeld, MusicRequest, MusicRequestFilter, MusicRequestKind, SongThere, comes_back,
};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id, Provider, ProviderRef, Result};
use rusqlite::{Connection, params};
use unicode_normalization::UnicodeNormalization;

use crate::sql::{DbResult, get_enum, get_id, idb};
use crate::sync::Tx;

const COLS: &str =
    "id, user_id, kind, mbid, title, artist, state, approved_by, created_at, updated_at, error";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MusicRequest> {
    let approved: Option<Vec<u8>> = r.get(7)?;
    Ok(MusicRequest {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        kind: get_enum::<MusicRequestKind>(r, 2)?,
        mbid: r.get(3)?,
        title: r.get(4)?,
        artist: r.get(5)?,
        state: get_enum::<RequestState>(r, 6)?,
        approved_by: approved
            .and_then(|b| <[u8; 16]>::try_from(b.as_slice()).ok())
            .map(Id::from_bytes),
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        error: r.get(10)?,
    })
}

fn query(c: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<MusicRequest>> {
    let mut stmt = c.prepare_cached(sql).db()?;
    stmt.query_map(args, row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// `again`: one that ended as available does not count.
fn find_active(
    c: &Connection,
    kind: MusicRequestKind,
    mbid: &str,
    again: bool,
) -> Result<Option<MusicRequest>> {
    Ok(query(
        c,
        &format!(
            "SELECT {COLS} FROM music_request WHERE kind = ?1 AND mbid = ?2 \
             AND state NOT IN ('declined','failed') AND NOT (?3 AND state = 'available') \
             ORDER BY created_at DESC LIMIT 1"
        ),
        &[&kind.as_str(), &mbid, &again],
    )?
    .into_iter()
    .next())
}

pub fn insert_unique(
    tx: &mut Tx<'_>,
    r: &MusicRequest,
    again: bool,
) -> Result<Option<MusicRequest>> {
    if let Some(old) = find_active(tx.conn(), r.kind, &r.mbid, again)? {
        return Ok(Some(old));
    }
    tx.conn()
        .execute(
            &format!(
                "INSERT INTO music_request({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"
            ),
            params![
                idb(&r.id),
                idb(&r.user_id),
                r.kind.as_str(),
                r.mbid,
                r.title,
                r.artist,
                r.state.as_str(),
                r.approved_by.as_ref().map(|i| idb(i).to_vec()),
                r.created_at,
                r.updated_at,
                r.error
            ],
        )
        .db()?;
    Ok(None)
}

pub fn get(c: &Connection, id: Id) -> Result<MusicRequest> {
    query(
        c,
        &format!("SELECT {COLS} FROM music_request WHERE id = ?1"),
        &[&idb(&id)],
    )?
    .into_iter()
    .next()
    .ok_or(EngineError::NotFound)
}

pub fn update_if_state(tx: &mut Tx<'_>, r: &MusicRequest, expected: RequestState) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE music_request SET state=?2, approved_by=?3, updated_at=?4, error=?5 \
             WHERE id=?1 AND state=?6 AND (?7 = 0 OR NOT EXISTS (\
             SELECT 1 FROM music_request o WHERE o.id <> music_request.id \
             AND o.kind = music_request.kind AND o.mbid = music_request.mbid \
             AND o.state NOT IN ('declined','failed') \
             AND NOT (o.state = 'available' AND o.created_at <= music_request.created_at)))",
            params![
                idb(&r.id),
                r.state.as_str(),
                r.approved_by.as_ref().map(|i| idb(i).to_vec()),
                r.updated_at,
                r.error,
                expected.as_str(),
                comes_back(expected, r.state)
            ],
        )
        .db()?;
    Ok(n > 0)
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    tx.conn()
        .execute("DELETE FROM music_request WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}

pub fn delete_if_state(tx: &mut Tx<'_>, id: Id, expected: RequestState) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "DELETE FROM music_request WHERE id = ?1 AND state = ?2",
            params![idb(&id), expected.as_str()],
        )
        .db()?;
    Ok(n > 0)
}

pub fn list(c: &Connection, f: &MusicRequestFilter) -> Result<Vec<MusicRequest>> {
    let user: Option<Vec<u8>> = f.user.as_ref().map(|u| idb(u).to_vec());
    let state: Option<&str> = f.state.map(RequestState::as_str);
    let limit = i64::from(if f.limit == 0 { 50 } else { f.limit.min(200) });
    query(
        c,
        &format!(
            "SELECT {COLS} FROM music_request WHERE (?1 IS NULL OR user_id = ?1) \
             AND (?2 IS NULL OR state = ?2) AND (?5 = 0 OR NOT EXISTS \
               (SELECT 1 FROM playlist_import_song s WHERE s.request_id = music_request.id AND s.own = 1)) \
             ORDER BY created_at DESC, rowid DESC LIMIT ?3 OFFSET ?4"
        ),
        &[&user, &state, &limit, &i64::from(f.offset), &f.no_groups],
    )
}

pub fn count_since(c: &Connection, user: Id, since: i64) -> Result<u32> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM music_request WHERE user_id = ?1 AND created_at >= ?2",
            params![idb(&user), since],
            |r| r.get(0),
        )
        .db()?;
    Ok(n.max(0) as u32)
}

/// An album with this release group id that has a live track with a live file.
pub fn album_in_library(c: &Connection, release_group: &str) -> Result<bool> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM provider_ref p JOIN item a ON a.id = p.item_id \
             WHERE p.provider = 'musicbrainz_release_group' AND p.external_id = ?1 \
             AND a.kind = 'album' AND a.missing_since IS NULL \
             AND EXISTS (SELECT 1 FROM item t JOIN file f ON f.item_id = t.id \
                         WHERE t.parent_id = a.id AND t.kind = 'track' AND t.missing_since IS NULL \
                         AND f.missing_since IS NULL)",
            params![release_group],
            |r| r.get(0),
        )
        .db()?;
    Ok(n > 0)
}

/// How much of the album with this release group id is there. Two albums can carry the id: the one
/// with more of it counts. A copy of a track (same disc and number) is no second track.
pub fn album_held(c: &Connection, release_group: &str) -> Result<AlbumHeld> {
    c.query_row(
        "WITH t AS (SELECT a.id AS album, COALESCE(tr.disc, 1) AS disc, tr.number AS number, t.id AS id \
             FROM provider_ref p JOIN item a ON a.id = p.item_id \
             JOIN item t ON t.parent_id = a.id LEFT JOIN track tr ON tr.item_id = t.id \
             WHERE p.provider = 'musicbrainz_release_group' AND p.external_id = ?1 \
             AND a.kind = 'album' AND a.missing_since IS NULL \
             AND t.kind = 'track' AND t.missing_since IS NULL \
             AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = t.id AND f.missing_since IS NULL)), \
         d AS (SELECT album, COUNT(DISTINCT COALESCE(CAST(number AS TEXT), hex(id))) AS n, \
             COALESCE(MAX(number % 100), 0) AS top FROM t GROUP BY album, disc) \
         SELECT SUM(n), SUM(top) FROM d GROUP BY album \
         UNION ALL SELECT 0, 0 ORDER BY 1 DESC, 2 DESC LIMIT 1",
        params![release_group],
        |r| {
            let n = |i: usize| Ok::<_, rusqlite::Error>(r.get::<_, i64>(i)?.clamp(0, 100_000) as u32);
            Ok(AlbumHeld {
                tracks: n(0)?,
                at_least: n(1)?,
            })
        },
    )
    .db()
}

/// The confidence of a number the engine knows from what it was asked for: below a tag and a match
/// by hand, above a guess.
const IMPORTED: f64 = 0.99;

/// `true` once every one of `files` is a live file of a live track. The album they became (for a
/// song: the track) then carries `mbid`, unless a tag or somebody by hand said otherwise. Files that
/// ended up in several albums are linked to none.
pub fn link_imported(
    tx: &mut Tx<'_>,
    files: &[std::path::PathBuf],
    kind: MusicRequestKind,
    mbid: &str,
    now: i64,
) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let mut found: Vec<Id> = Vec::new();
    for f in files {
        let (Some(dir), Some(name)) = (f.parent(), f.file_name()) else {
            return Ok(false);
        };
        let row = tx
            .conn()
            .query_row(
                "SELECT t.id, t.parent_id FROM dir d JOIN file f ON f.dir_id = d.id \
                 JOIN item t ON t.id = f.item_id \
                 WHERE d.path = ?1 AND f.name = ?2 AND f.missing_since IS NULL \
                 AND t.kind = 'track' AND t.missing_since IS NULL AND t.parent_id IS NOT NULL",
                params![dir.to_string_lossy(), name.to_string_lossy()],
                |r| Ok((get_id(r, 0)?, get_id(r, 1)?)),
            )
            .optional()
            .db()?;
        let Some((track, album)) = row else {
            return Ok(false);
        };
        found.push(if kind == MusicRequestKind::Track {
            track
        } else {
            album
        });
    }
    found.sort_unstable();
    found.dedup();
    if let [item] = found[..] {
        let provider = match kind {
            MusicRequestKind::Track => Provider::MusicBrainzRecording,
            _ => Provider::MusicBrainzReleaseGroup,
        };
        super::misc::provider_set_if_unsure(
            tx,
            &ProviderRef {
                item_id: item,
                provider,
                external_id: mbid.to_owned(),
                confidence: Some(IMPORTED),
                fetched_at: now,
            },
        )?;
    }
    Ok(!found.is_empty())
}

/// See `MusicAvailabilityRepo::link_song`.
pub fn link_song(
    tx: &mut Tx<'_>,
    file: &std::path::Path,
    single: &str,
    title: &str,
    recording: &str,
    now: i64,
) -> Result<Option<Vec<String>>> {
    let one = [file.to_owned()];
    if !link_imported(tx, &one, MusicRequestKind::Track, recording, now)? {
        return Ok(None);
    }
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Ok(None);
    };
    let (track, album_title, number, songs) = tx
        .conn()
        .query_row(
            "SELECT t.id, a.title, COALESCE(tr.number, 0), (SELECT COUNT(*) FROM item o WHERE o.parent_id = a.id \
                 AND o.kind = 'track' AND o.missing_since IS NULL) \
             FROM dir d JOIN file f ON f.dir_id = d.id JOIN item t ON t.id = f.item_id JOIN item a ON a.id = t.parent_id \
             LEFT JOIN track tr ON tr.item_id = t.id \
             WHERE d.path = ?1 AND f.name = ?2 AND f.missing_since IS NULL AND t.missing_since IS NULL",
            params![dir.to_string_lossy(), name.to_string_lossy()],
            |r| {
                Ok((
                    get_id(r, 0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .db()?;
    // An album may be called like its single ("thank u, next"): its song has another number there.
    if album_title.trim().to_lowercase() == title.trim().to_lowercase() && songs == 1 && number <= 1
    {
        link_imported(tx, &one, MusicRequestKind::Album, single, now)?;
    }
    let mut st = tx
        .conn()
        .prepare(
            "SELECT DISTINCT external_id FROM provider_ref WHERE item_id = ?1 \
             AND provider IN ('musicbrainz_track', 'musicbrainz_recording')",
        )
        .db()?;
    let ids = st
        .query_map(params![idb(&track)], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<Vec<String>, _>>()
        .db()?;
    Ok(Some(ids))
}

/// See `MusicAvailabilityRepo::songs_from`.
pub fn songs_from(c: &Connection, word: &str) -> Result<Vec<SongThere>> {
    let start: String = word
        .chars()
        .flat_map(|x| {
            matches!(x, '%' | '_' | '\\')
                .then_some('\\')
                .into_iter()
                .chain([x])
        })
        .collect();
    let mut st = c
        .prepare(
            "SELECT t.title, a.title, COALESCE(ar.title, ''), COALESCE(m.duration_ms, 0), d.path, f.name \
             FROM item t JOIN item a ON a.id = t.parent_id LEFT JOIN item ar ON ar.id = a.parent_id \
             JOIN file f ON f.item_id = t.id JOIN dir d ON d.id = f.dir_id LEFT JOIN media_info m ON m.file_id = f.id \
             WHERE t.kind = 'track' AND t.missing_since IS NULL AND f.missing_since IS NULL AND t.title LIKE ?1 ESCAPE '\\'",
        )
        .db()?;
    let rows = st
        .query_map(params![format!("{start}%")], |r| {
            Ok(SongThere {
                title: r.get(0)?,
                album: r.get(1)?,
                artist: r.get(2)?,
                length_ms: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                path: std::path::Path::new(&r.get::<_, String>(4)?).join(r.get::<_, String>(5)?),
            })
        })
        .db()?;
    rows.collect::<std::result::Result<_, _>>().db()
}

/// See `MusicAvailabilityRepo::song_album`.
pub fn song_album(c: &Connection, recordings: &[String]) -> Result<Option<Id>> {
    use rusqlite::OptionalExtension;
    for r in recordings {
        let found = c
            .query_row(
                "SELECT t.parent_id FROM provider_ref p JOIN item t ON t.id = p.item_id \
                 WHERE p.provider IN ('musicbrainz_track', 'musicbrainz_recording') AND p.external_id = ?1 \
                 AND t.kind = 'track' AND t.missing_since IS NULL AND t.parent_id IS NOT NULL \
                 AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = t.id AND f.missing_since IS NULL) LIMIT 1",
                params![r],
                |r| get_id(r, 0),
            )
            .optional()
            .db()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The live files of live tracks whose path ends in each of `tails` (folder and name at least).
/// `None` when one is missing or fits more than one file.
pub fn files_ending(
    c: &Connection,
    tails: &[std::path::PathBuf],
) -> Result<Option<Vec<std::path::PathBuf>>> {
    // The folders first: there are far fewer of them than files.
    let mut st = c
        .prepare(
            "SELECT d.path FROM dir d JOIN file f ON f.dir_id = d.id JOIN item t ON t.id = f.item_id \
             WHERE substr(d.path, -length(?1)) = ?1 AND f.name = ?2 AND f.missing_since IS NULL \
             AND t.kind = 'track' AND t.missing_since IS NULL LIMIT 2",
        )
        .db()?;
    let mut out = Vec::new();
    for t in tails {
        let (Some(dir), Some(name)) = (t.parent(), t.file_name()) else {
            return Ok(None);
        };
        if dir.as_os_str().is_empty() {
            return Ok(None);
        }
        let end = format!("/{}", dir.to_string_lossy().trim_start_matches('/'));
        let found = st
            .query_map(params![end, name.to_string_lossy()], |r| {
                r.get::<_, String>(0)
            })
            .db()?
            .collect::<std::result::Result<Vec<_>, _>>()
            .db()?;
        let [one] = &found[..] else {
            return Ok(None);
        };
        out.push(std::path::Path::new(one).join(name));
    }
    Ok(Some(out))
}

/// See `MusicAvailabilityRepo::songs_missed`. Also those of a playlist that is deleted while its requests are on their way.
pub fn songs_missed(c: &Connection) -> Result<Vec<(String, Option<String>)>> {
    let mut st = c
        .prepare_cached("SELECT title, recording FROM playlist_import_song WHERE state <> 'here'")
        .db()?;
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .map(|r| r.db())
        .collect()
}

/// See `MusicAvailabilityRepo::songs_awaited`.
pub fn songs_awaited(c: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut st = c
        .prepare_cached(
            "SELECT title, artist, album FROM playlist_import_song WHERE state = 'waiting' AND album <> ''",
        )
        .db()?;
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .db()?
        .map(|r| r.db())
        .collect()
}

/// See `MusicAvailabilityRepo::file_used`. Also a file that is missing by now counts, and a song that several files share.
/// The name is compared in every way a disk may write it: macOS keeps accents apart from their letters.
pub fn file_used(c: &Connection, tail: &std::path::Path) -> Result<bool> {
    let (Some(dir), Some(name)) = (tail.parent(), tail.file_name()) else {
        return Ok(true);
    };
    if dir.as_os_str().is_empty() {
        return Ok(true);
    }
    let end = format!("/{}", dir.to_string_lossy().trim_start_matches('/'));
    let name = name.to_string_lossy().into_owned();
    let same = |a: &str, b: &str| {
        let plain = |t: &str| t.nfc().flat_map(char::to_lowercase).collect::<String>();
        plain(a).ends_with(&plain(b))
    };
    // By its kind: a disk that ignores upper and lower case may have renamed it.
    let mut st = c
        .prepare(
            "SELECT d.path, f.name, t.id, t.content_key, a.id, a.content_key FROM file f JOIN dir d ON d.id = f.dir_id \
             JOIN item t ON t.id = f.item_id LEFT JOIN item a ON a.id = t.parent_id WHERE t.kind = 'track'",
        )
        .db()?;
    type Row = (String, String, [Vec<u8>; 2], [String; 2]);
    let rows = st
        .query_map([], |r| {
            let album: Option<Vec<u8>> = r.get(4)?;
            let key: Option<String> = r.get(5)?;
            Ok((
                r.get(0)?,
                r.get(1)?,
                [r.get(2)?, album.unwrap_or_default()],
                [r.get(3)?, key.unwrap_or_default()],
            ))
        })
        .db()?;
    let mut hits: Vec<Row> = Vec::new();
    for row in rows {
        let row: Row = row.db()?;
        if same(&row.1, &name) && same(&row.0, &end) {
            hits.push(row);
        }
    }
    let hits: Vec<Track> = hits.into_iter().map(|h| (h.2, h.3)).collect();
    any_used(c, &hits)
}

/// A song and its album: their ids and content keys.
type Track = ([Vec<u8>; 2], [String; 2]);

/// See `MusicAvailabilityRepo::song_used`. Also a song whose files are missing by now counts.
pub fn song_used(c: &Connection, recording: &str, title: &str, artist: &str) -> Result<bool> {
    let plain = |t: &str| -> String {
        let t = t.nfc().flat_map(char::to_lowercase);
        t.filter(|c| c.is_alphanumeric()).collect()
    };
    let mut st = c
        .prepare(
            "SELECT t.title, g.title, t.id, t.content_key, a.id, a.content_key, \
                 EXISTS (SELECT 1 FROM provider_ref p WHERE p.item_id = t.id AND p.external_id = ?1 \
                     AND p.provider IN ('musicbrainz_track', 'musicbrainz_recording')) \
             FROM item t LEFT JOIN item a ON a.id = t.parent_id LEFT JOIN item g ON g.id = a.parent_id \
             WHERE t.kind = 'track'",
        )
        .db()?;
    let rows = st
        .query_map([recording.to_ascii_lowercase()], |r| {
            let (by, key): (Option<String>, Option<String>) = (r.get(1)?, r.get(5)?);
            let album: Option<Vec<u8>> = r.get(4)?;
            let song: Track = (
                [r.get(2)?, album.unwrap_or_default()],
                [r.get(3)?, key.unwrap_or_default()],
            );
            Ok((r.get::<_, String>(0)?, by, r.get::<_, bool>(6)?, song))
        })
        .db()?;
    let (title, artist) = (plain(title), plain(artist));
    let mut hits = Vec::new();
    for row in rows {
        let (name, by, same, song) = row.db()?;
        let by = by.as_deref().map(plain).unwrap_or_default();
        // An artist nobody knows could be this one.
        let named = plain(&name) == title && (by == artist || by.is_empty() || artist.is_empty());
        if same || named {
            hits.push(song);
        }
    }
    any_used(c, &hits)
}

/// Did anybody play one of them, like it or its album, or put it into a list?
fn any_used(c: &Connection, hits: &[Track]) -> Result<bool> {
    let mut asks = c
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM user_item_data WHERE content_key = ?2 AND (played <> 0 OR play_count > 0 \
                 OR position_ms > 0 OR is_favorite <> 0 OR rating IS NOT NULL OR last_played_at IS NOT NULL)) \
             OR EXISTS (SELECT 1 FROM play_event WHERE item_id = ?1) \
             OR EXISTS (SELECT 1 FROM play_session WHERE item_id = ?1) \
             OR EXISTS (SELECT 1 FROM playlist_entry WHERE item_id = ?1 OR content_key = ?2) \
             OR EXISTS (SELECT 1 FROM tree_playlist_entry WHERE item_id = ?1) \
             OR EXISTS (SELECT 1 FROM collection_item WHERE item_id = ?1) \
             OR EXISTS (SELECT 1 FROM user_item_data WHERE content_key = ?3 AND (is_favorite <> 0 OR rating IS NOT NULL)) \
             OR EXISTS (SELECT 1 FROM playlist_entry WHERE item_id = ?4 OR content_key = ?3) \
             OR EXISTS (SELECT 1 FROM collection_item WHERE item_id = ?4)",
        )
        .db()?;
    for ([track, album], [key, album_key]) in hits {
        if asks
            .query_row(params![track, key, album_key, album], |r| r.get(0))
            .db()?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A live track item with a live file that carries this MusicBrainz recording id. The tags
/// store the recording id (`MUSICBRAINZ_TRACKID`) as `musicbrainz_recording` and the release-track
/// id as `musicbrainz_track`; AcoustID stores the recording id as both, so either one matches.
pub fn track_in_library(c: &Connection, recording: &str) -> Result<bool> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM provider_ref p JOIN item t ON t.id = p.item_id \
             WHERE p.provider IN ('musicbrainz_track', 'musicbrainz_recording') AND p.external_id = ?1 \
             AND t.kind = 'track' AND t.missing_since IS NULL \
             AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = t.id AND f.missing_since IS NULL)",
            params![recording],
            |r| r.get(0),
        )
        .db()?;
    Ok(n > 0)
}

/// The live files of the tracks of an album with this release group id.
pub fn album_files(c: &Connection, release_group: &str) -> Result<Vec<std::path::PathBuf>> {
    let mut st = c
        .prepare(
            "SELECT d.path, f.name FROM provider_ref p JOIN item a ON a.id = p.item_id \
             JOIN item t ON t.parent_id = a.id JOIN file f ON f.item_id = t.id \
             JOIN dir d ON d.id = f.dir_id \
             WHERE p.provider = 'musicbrainz_release_group' AND p.external_id = ?1 \
             AND a.kind = 'album' AND a.missing_since IS NULL \
             AND t.kind = 'track' AND t.missing_since IS NULL AND f.missing_since IS NULL \
             ORDER BY d.path, f.name",
        )
        .db()?;
    let rows = st
        .query_map(params![release_group], |r| {
            Ok(std::path::Path::new(&r.get::<_, String>(0)?).join(r.get::<_, String>(1)?))
        })
        .db()?;
    rows.collect::<std::result::Result<Vec<_>, _>>().db()
}

/// An artist with this id that has at least one album with a live track file.
pub fn artist_in_library(c: &Connection, artist: &str) -> Result<bool> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM provider_ref p JOIN item r ON r.id = p.item_id \
             WHERE p.provider = 'musicbrainz_artist' AND p.external_id = ?1 \
             AND r.kind = 'artist' AND r.missing_since IS NULL \
             AND EXISTS (SELECT 1 FROM item a JOIN item t ON t.parent_id = a.id \
                         JOIN file f ON f.item_id = t.id \
                         WHERE a.parent_id = r.id AND a.kind = 'album' AND a.missing_since IS NULL \
                         AND t.kind = 'track' AND t.missing_since IS NULL AND f.missing_since IS NULL)",
            params![artist],
            |r| r.get(0),
        )
        .db()?;
    Ok(n > 0)
}

/// The live album item with this release group id (first added wins).
pub fn album_item(c: &Connection, release_group: &str) -> Result<Option<Id>> {
    use rusqlite::OptionalExtension;
    c.query_row(
        "SELECT a.id FROM provider_ref p JOIN item a ON a.id = p.item_id \
         WHERE p.provider = 'musicbrainz_release_group' AND p.external_id = ?1 \
         AND a.kind = 'album' AND a.missing_since IS NULL \
         AND EXISTS (SELECT 1 FROM item t JOIN file f ON f.item_id = t.id \
                     WHERE t.parent_id = a.id AND t.kind = 'track' AND t.missing_since IS NULL \
                     AND f.missing_since IS NULL) \
         ORDER BY a.added_at, a.rowid LIMIT 1",
        params![release_group],
        |r| get_id(r, 0),
    )
    .optional()
    .db()
}

/// The live artist item with this MusicBrainz id that holds at least one playable track.
pub fn artist_item(c: &Connection, artist: &str) -> Result<Option<Id>> {
    use rusqlite::OptionalExtension;
    c.query_row(
        "SELECT r.id FROM provider_ref p JOIN item r ON r.id = p.item_id \
         WHERE p.provider = 'musicbrainz_artist' AND p.external_id = ?1 \
         AND r.kind = 'artist' AND r.missing_since IS NULL \
         AND EXISTS (SELECT 1 FROM item a JOIN item t ON t.parent_id = a.id \
                     JOIN file f ON f.item_id = t.id \
                     WHERE a.parent_id = r.id AND a.kind = 'album' AND a.missing_since IS NULL \
                     AND t.kind = 'track' AND t.missing_since IS NULL AND f.missing_since IS NULL) \
         ORDER BY r.added_at, r.rowid LIMIT 1",
        params![artist],
        |r| get_id(r, 0),
    )
    .optional()
    .db()
}
