//! Playlists from a file (see migration 0064): the songs that are not there keep their place beside the entries. The entries
//! stay 0..n-1 without gaps, so whoever reads them knows nothing of this. Wherever the order of both changes at once it is
//! read whole, changed and written back; only what moved is written.

use std::collections::{HashMap, HashSet};

use engine_domain::music_requests::NOTHING_FOUND;
use engine_domain::playlist_import::{
    AskedSong, GroupCounts, GroupState, Held, IMPORTS_FULL, ImportSlot, LibrarySong,
    MAX_IMPORT_SONGS, MAX_IMPORT_TEXT, MAX_IMPORTS, MissingSong, OpenSong, PlaylistImport,
    REQUEST_CHANGED, SongState, WantedSong,
};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id, NewEntry, Playlist, Result};
use rusqlite::{Connection, OptionalExtension, params};

use super::playlist::{insert_entries, touch};
use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

/// Every live track once, with what its file says: the best known artist, the code of the song, its numbers outside.
pub fn library_songs(c: &Connection) -> Result<Vec<LibrarySong>> {
    let mut numbers: HashMap<Id, String> = HashMap::new();
    let mut st = c
        .prepare(
            "SELECT item_id, external_id FROM provider_ref WHERE provider = 'musicbrainz_recording'",
        )
        .db()?;
    for r in st
        .query_map([], |r| Ok((get_id(r, 0)?, r.get::<_, String>(1)?)))
        .db()?
    {
        let (id, n) = r.db()?;
        numbers.insert(id, n);
    }
    let mut st = c
        .prepare(
            "SELECT i.id, i.content_key, i.title, \
               COALESCE(te.artist, CASE WHEN json_valid(m.probe_json) THEN json_extract(m.probe_json, '$.artist') END, ''), \
               COALESCE(a.title, ''), COALESCE(p.title, ''), a.parent_id, COALESCE(i.runtime_ms, m.duration_ms), \
               CASE WHEN json_valid(m.probe_json) THEN json_extract(m.probe_json, '$.isrc') END \
             FROM item i JOIN file f ON f.item_id = i.id AND f.missing_since IS NULL \
             LEFT JOIN media_info m ON m.file_id = f.id LEFT JOIN track_edit te ON te.item_id = i.id \
             LEFT JOIN item a ON a.id = i.parent_id LEFT JOIN item p ON p.id = a.parent_id \
             WHERE i.kind = 'track' AND i.missing_since IS NULL ORDER BY i.added_at, i.id",
        )
        .db()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let rows = st
        .query_map([], |r| {
            Ok(LibrarySong {
                id: get_id(r, 0)?,
                content_key: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                album_artist: r.get(5)?,
                artist_item: get_opt_id(r, 6)?,
                duration_ms: r
                    .get::<_, Option<i64>>(7)?
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| *n > 0),
                isrc: r.get(8)?,
                recording: None,
            })
        })
        .db()?;
    for r in rows {
        let mut s = r.db()?;
        // A song with two files is one song.
        if seen.insert(s.id) {
            s.recording = numbers.remove(&s.id);
            out.push(s);
        }
    }
    Ok(out)
}

// ---- the order ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Entry(Id),
    Missing(Id),
}

type At = HashMap<Id, (i64, i64)>;

/// Entries and missing songs in one order, with the numbers they have now.
fn order(c: &Connection, playlist: Id, import: Id) -> Result<(Vec<Place>, At)> {
    let mut at = At::new();
    let mut all: Vec<((i64, i64, i64), Place)> = Vec::new();
    let mut st = c
        .prepare_cached("SELECT id, pos FROM playlist_entry WHERE playlist_id = ?1")
        .db()?;
    for r in st
        .query_map([idb(&playlist)], |r| Ok((get_id(r, 0)?, r.get(1)?)))
        .db()?
    {
        let (id, pos) = r.db()?;
        at.insert(id, (pos, 0));
        all.push(((pos, 1, 0), Place::Entry(id)));
    }
    let mut st = c
        .prepare_cached(
            "SELECT id, gap, ord FROM playlist_import_song WHERE import_id = ?1 AND state <> 'here'",
        )
        .db()?;
    for r in st
        .query_map([idb(&import)], |r| {
            Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?))
        })
        .db()?
    {
        let (id, gap, ord): (Id, i64, i64) = r.db()?;
        at.insert(id, (gap, ord));
        all.push(((gap, 0, ord), Place::Missing(id)));
    }
    all.sort_by_key(|(k, _)| *k);
    Ok((all.into_iter().map(|(_, p)| p).collect(), at))
}

fn write_order(tx: &Tx<'_>, order: &[Place], was: &At) -> Result<()> {
    let mut entry = tx
        .conn()
        .prepare_cached("UPDATE playlist_entry SET pos = ?2 WHERE id = ?1")
        .db()?;
    let mut song = tx
        .conn()
        .prepare_cached("UPDATE playlist_import_song SET gap = ?2, ord = ?3 WHERE id = ?1")
        .db()?;
    let (mut pos, mut ord) = (0_i64, 0_i64);
    for p in order {
        match p {
            Place::Entry(id) => {
                if was.get(id) != Some(&(pos, 0)) {
                    entry.execute(params![idb(id), pos]).db()?;
                }
                pos += 1;
                ord = 0;
            }
            Place::Missing(id) => {
                if was.get(id) != Some(&(pos, ord)) {
                    song.execute(params![idb(id), pos, ord]).db()?;
                }
                ord += 1;
            }
        }
    }
    Ok(())
}

const OF_LIST: &str =
    "state <> 'here' AND import_id IN (SELECT id FROM playlist_import WHERE playlist_id = ?1)";

/// `n` entries come in at `at`; the missing songs of that place stay before them.
pub(super) fn entries_added(tx: &Tx<'_>, playlist: Id, at: i64, n: i64) -> Result<()> {
    tx.conn()
        .execute(
            &format!("UPDATE playlist_import_song SET gap = gap + ?3 WHERE gap > ?2 AND {OF_LIST}"),
            params![idb(&playlist), at, n],
        )
        .db()?;
    Ok(())
}

pub(super) fn entry_moved(tx: &Tx<'_>, playlist: Id, from: i64, to: i64) -> Result<()> {
    for (past, by) in [(from, -1), (to, 1)] {
        tx.conn()
            .execute(
                &format!(
                    "UPDATE playlist_import_song SET gap = gap + ?3 WHERE gap > ?2 AND {OF_LIST}"
                ),
                params![idb(&playlist), past, by],
            )
            .db()?;
    }
    Ok(())
}

/// Called before the entries are taken out: what stays moves together, songs that come to stand at one place keep their order.
pub(super) fn entries_going(tx: &Tx<'_>, playlist: Id, entries: &[Id]) -> Result<()> {
    let import = tx
        .conn()
        .query_row(
            "SELECT p.id FROM playlist_import p WHERE p.playlist_id = ?1 AND EXISTS \
               (SELECT 1 FROM playlist_import_song s WHERE s.import_id = p.id AND s.state <> 'here')",
            [idb(&playlist)],
            |r| get_id(r, 0),
        )
        .optional()
        .db()?;
    let Some(import) = import else { return Ok(()) };
    let gone: HashSet<Id> = entries.iter().copied().collect();
    let (mut all, was) = order(tx.conn(), playlist, import)?;
    all.retain(|p| !matches!(p, Place::Entry(id) if gone.contains(id)));
    write_order(tx, &all, &was)
}

// ---- making and growing ----

fn insert_song(tx: &Tx<'_>, import: Id, s: &ImportSlot, entry: Option<Id>) -> Result<Id> {
    let id = new_id();
    let state = if entry.is_some() {
        SongState::Here
    } else {
        SongState::Missing
    };
    let artists = serde_json::to_string(&s.song.artists).unwrap_or_else(|_| "[]".into());
    tx.conn()
        .prepare_cached(
            "INSERT INTO playlist_import_song(id, import_id, song_key, gap, ord, title, artist, artists, album, isrc, \
             duration_ms, state, entry_id) VALUES (?1, ?2, ?3, -1, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .db()?
        .execute(params![
            idb(&id),
            idb(&import),
            s.key,
            s.song.title,
            s.song.artist,
            artists,
            s.song.album,
            s.song.isrc,
            s.song.duration_ms.and_then(|n| i64::try_from(n).ok()),
            state.as_str(),
            entry.as_ref().map(idb),
        ])
        .db()?;
    Ok(id)
}

/// Writes a song of the file: as an entry, still without its right position, or as a missing one.
fn put(tx: &Tx<'_>, playlist: Id, import: Id, s: &ImportSlot, now: i64) -> Result<Place> {
    Ok(match &s.entry {
        Some(e) => {
            let id = insert_entries(tx, playlist, std::slice::from_ref(e), -1, now)?[0];
            insert_song(tx, import, s, Some(id))?;
            Place::Entry(id)
        }
        None => Place::Missing(insert_song(tx, import, s, None)?),
    })
}

pub fn create(
    tx: &mut Tx<'_>,
    list: &Playlist,
    import: Id,
    source: &str,
    slots: Vec<ImportSlot>,
) -> Result<()> {
    // A deleted playlist takes no room.
    tidy(tx)?;
    super::playlist::create(tx, list, &[])?;
    tx.conn()
        .execute(
            "INSERT INTO playlist_import(id, user_id, playlist_id, name, source, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![idb(&import), idb(&list.owner), idb(&list.id), list.name, source, list.created_at],
        )
        .db()?;
    let mut order = Vec::with_capacity(slots.len());
    for s in &slots {
        order.push(put(tx, list.id, import, s, list.created_at)?);
    }
    check_room(tx, list.owner)?;
    write_order(tx, &order, &At::new())
}

/// Called after writing: an error takes everything back.
fn check_room(tx: &Tx<'_>, owner: Id) -> Result<()> {
    let (lists, songs, text): (u32, u32, u64) = tx
        .conn()
        .query_row(
            "SELECT COUNT(DISTINCT p.id), COUNT(s.id), COALESCE(SUM(OCTET_LENGTH(s.song_key) + OCTET_LENGTH(s.title) \
               + OCTET_LENGTH(s.artist) + OCTET_LENGTH(s.artists) + OCTET_LENGTH(s.album)), 0) \
             FROM playlist_import p LEFT JOIN playlist_import_song s ON s.import_id = p.id WHERE p.user_id = ?1",
            [idb(&owner)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?.unsigned_abs())),
        )
        .db()?;
    if lists <= MAX_IMPORTS && songs <= MAX_IMPORT_SONGS && text <= MAX_IMPORT_TEXT {
        return Ok(());
    }
    Err(EngineError::Refused {
        code: IMPORTS_FULL,
        message: "Deine importierten Playlists sind zusammen zu groß. Lösche eine, die du nicht mehr brauchst."
            .into(),
        retry_after: None,
    })
}

pub fn extend(tx: &mut Tx<'_>, import: Id, slots: Vec<ImportSlot>, now: i64) -> Result<(u32, u32)> {
    tidy(tx)?;
    let (playlist, owner): (Id, Id) = tx
        .conn()
        .query_row(
            "SELECT playlist_id, user_id FROM playlist_import WHERE id = ?1 AND playlist_id IS NOT NULL",
            [idb(&import)],
            |r| Ok((get_id(r, 0)?, get_id(r, 1)?)),
        )
        .optional()
        .db()?
        .ok_or(EngineError::NotFound)?;
    let (old, was) = order(tx.conn(), playlist, import)?;
    // Where the songs the import knows stand today; who was taken out has no place, but is known.
    let mut known: HashMap<String, Vec<Option<Place>>> = HashMap::new();
    {
        let standing: HashSet<Id> = was.keys().copied().collect();
        let mut st = tx
            .conn()
            .prepare_cached(
                "SELECT song_key, id, entry_id, state FROM playlist_import_song WHERE import_id = ?1 ORDER BY rowid DESC",
            )
            .db()?;
        let rows = st
            .query_map([idb(&import)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    get_id(r, 1)?,
                    get_opt_id(r, 2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .db()?;
        for r in rows {
            let (key, id, entry, state) = r.db()?;
            let place = if state == "here" {
                entry.filter(|e| standing.contains(e)).map(Place::Entry)
            } else {
                Some(Place::Missing(id))
            };
            known.entry(key).or_default().push(place);
        }
    }
    // Every new song goes behind the one that stands before it in the file; those at the front go to the front.
    let mut front = Vec::new();
    let mut behind: HashMap<Id, Vec<Place>> = HashMap::new();
    let mut last: Option<Id> = None;
    let (mut came, mut missing) = (0, 0);
    for s in &slots {
        match known.get_mut(&s.key).and_then(Vec::pop) {
            Some(Some(Place::Entry(id) | Place::Missing(id))) => last = Some(id),
            Some(None) => {}
            None => {
                let p = put(tx, playlist, import, s, now)?;
                if s.entry.is_some() {
                    came += 1;
                } else {
                    missing += 1;
                }
                match last {
                    Some(l) => behind.entry(l).or_default().push(p),
                    None => front.push(p),
                }
            }
        }
    }
    if came + missing > 0 {
        check_room(tx, owner)?;
    }
    let mut all = front;
    for p in old {
        let (Place::Entry(id) | Place::Missing(id)) = p;
        all.push(p);
        all.extend(behind.remove(&id).unwrap_or_default());
    }
    write_order(tx, &all, &was)?;
    touch(tx, playlist, now)?;
    Ok((came, missing))
}

/// The songs became tracks of the library: each takes its own place.
pub fn arrived(tx: &mut Tx<'_>, songs: Vec<(Id, NewEntry)>, now: i64) -> Result<u32> {
    let mut lists: HashMap<(Id, Id), HashMap<Id, NewEntry>> = HashMap::new();
    for (song, e) in songs {
        let of = tx
            .conn()
            .prepare_cached(
                "SELECT p.playlist_id, p.id FROM playlist_import_song s JOIN playlist_import p ON p.id = s.import_id \
                 WHERE s.id = ?1 AND s.state <> 'here' AND p.playlist_id IS NOT NULL",
            )
            .db()?
            .query_row([idb(&song)], |r| Ok((get_id(r, 0)?, get_id(r, 1)?)))
            .optional()
            .db()?;
        if let Some(of) = of {
            lists.entry(of).or_default().insert(song, e);
        }
    }
    let mut n = 0;
    for ((playlist, import), came) in lists {
        let (mut all, was) = order(tx.conn(), playlist, import)?;
        for p in &mut all {
            let Place::Missing(song) = *p else { continue };
            let Some(e) = came.get(&song) else { continue };
            let id = insert_entries(tx, playlist, std::slice::from_ref(e), -1, now)?[0];
            tx.conn()
                .prepare_cached(
                    "UPDATE playlist_import_song SET state = 'here', entry_id = ?2 WHERE id = ?1",
                )
                .db()?
                .execute(params![idb(&song), idb(&id)])
                .db()?;
            *p = Place::Entry(id);
            n += 1;
        }
        write_order(tx, &all, &was)?;
        touch(tx, playlist, now)?;
    }
    Ok(n)
}

pub fn drop_missing(tx: &mut Tx<'_>, playlist: Id, songs: &[Id]) -> Result<u32> {
    // The row stays as one that was there and was taken out: the next import of the file leaves it out. A request that is on
    // its way goes on by itself.
    let mut st = tx
        .conn()
        .prepare_cached(
            "UPDATE playlist_import_song SET state = 'here', entry_id = NULL, asked = 0, own = 0 \
             WHERE id = ?2 AND state <> 'here' AND import_id IN (SELECT id FROM playlist_import WHERE playlist_id = ?1)",
        )
        .db()?;
    let mut n = 0;
    for s in songs {
        n += st.execute(params![idb(&playlist), idb(s)]).db()?;
    }
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

// ---- reading ----

/// Counts over the songs that were asked for, with the state their requests have now. A request somebody deleted leaves the
/// song missing.
fn rows() -> String {
    let nothing = nothing_found();
    format!(
        "SELECT p.id, p.user_id, p.playlist_id, COALESCE(l.name, p.name), p.source, p.group_state, p.approved_by, \
       p.held, p.asked_at, \
       COUNT(s.id), \
       COALESCE(SUM(s.state = 'here' OR (s.state = 'asked' AND r.state = 'available')), 0), \
       COALESCE(SUM(s.state = 'asked' AND r.state IN ('pending', 'approved', 'processing', 'partially_available') AND NOT {nothing}), 0), \
       COALESCE(SUM(s.state = 'waiting'), 0), \
       COALESCE(SUM(s.state = 'waiting' AND s.approved = 0), 0), \
       COALESCE(SUM(s.state = 'asked' AND (r.state IS NULL OR r.state IN ('failed', 'declined') OR {nothing})), 0), \
       COALESCE(SUM(s.state = 'unknown'), 0) \
     FROM playlist_import p LEFT JOIN playlist l ON l.id = p.playlist_id \
     LEFT JOIN playlist_import_song s ON s.import_id = p.id AND s.asked = 1 \
     LEFT JOIN music_request r ON r.id = s.request_id"
    )
}

/// The request is still looked for, but the last search found nothing.
fn nothing_found() -> String {
    format!(
        "(r.state = 'processing' AND SUBSTR(COALESCE(r.error, ''), 1, LENGTH('{NOTHING_FOUND}')) = '{NOTHING_FOUND}')"
    )
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlaylistImport> {
    Ok(PlaylistImport {
        id: get_id(r, 0)?,
        owner: get_id(r, 1)?,
        playlist: get_opt_id(r, 2)?,
        name: r.get(3)?,
        source: r.get(4)?,
        group: GroupState::parse(&r.get::<_, String>(5)?),
        approved_by: get_opt_id(r, 6)?,
        held: r.get::<_, Option<String>>(7)?.and_then(|h| Held::parse(&h)),
        asked_at: r.get(8)?,
        counts: GroupCounts {
            total: r.get(9)?,
            here: r.get(10)?,
            coming: r.get(11)?,
            waiting: r.get(12)?,
            undecided: r.get(13)?,
            failed: r.get(14)?,
            unknown: r.get(15)?,
        },
    })
}

pub fn find(c: &Connection, by: &str, id: Id) -> Result<Option<PlaylistImport>> {
    c.query_row(
        &format!("{} WHERE {by} GROUP BY p.id", rows()),
        [idb(&id)],
        row,
    )
    .optional()
    .db()
}

pub fn list(c: &Connection, owner: Option<Id>) -> Result<Vec<PlaylistImport>> {
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only fixed text of this file is put in)
            "{} WHERE ?1 IS NULL OR p.user_id = ?1 GROUP BY p.id ORDER BY COALESCE(p.asked_at, 0) DESC, p.created_at DESC",
            rows()
        ))
        .db()?;
    st.query_map([owner.map(|o| idb(&o).to_vec())], row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn keys(c: &Connection, import: Id) -> Result<Vec<String>> {
    let mut st = c
        .prepare_cached("SELECT song_key FROM playlist_import_song WHERE import_id = ?1")
        .db()?;
    st.query_map([idb(&import)], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The columns of a song from `n` on.
fn wanted(r: &rusqlite::Row<'_>, n: usize) -> rusqlite::Result<WantedSong> {
    Ok(WantedSong {
        title: r.get(n)?,
        artist: r.get(n + 1)?,
        artists: serde_json::from_str(&r.get::<_, String>(n + 2)?).unwrap_or_default(),
        album: r.get(n + 3)?,
        isrc: r.get(n + 4)?,
        duration_ms: r
            .get::<_, Option<i64>>(n + 5)?
            .and_then(|d| u64::try_from(d).ok()),
    })
}

pub fn missing(c: &Connection, import: Id) -> Result<Vec<MissingSong>> {
    let mut st = c
        .prepare_cached(
            "SELECT s.id, s.gap, s.state, s.request_id, r.state, r.error, \
               s.title, s.artist, s.artists, s.album, s.isrc, s.duration_ms \
             FROM playlist_import_song s LEFT JOIN music_request r ON r.id = s.request_id \
             WHERE s.import_id = ?1 AND s.state <> 'here' ORDER BY s.gap, s.ord",
        )
        .db()?;
    st.query_map([idb(&import)], |r| {
        let request = get_opt_id(r, 3)?;
        let request_state = r
            .get::<_, Option<String>>(4)?
            .and_then(|s| s.parse::<RequestState>().ok());
        Ok(MissingSong {
            id: get_id(r, 0)?,
            gap: u32::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
            song: wanted(r, 6)?,
            state: SongState::parse(&r.get::<_, String>(2)?),
            request: request.filter(|_| request_state.is_some()),
            request_state,
            request_error: r.get(5)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

const OPEN: &str = "SELECT s.id, p.id, p.user_id, s.recording, s.request_id, \
       s.title, s.artist, s.artists, s.album, s.isrc, s.duration_ms \
     FROM playlist_import p JOIN playlist_import_song s ON s.import_id = p.id";

fn open_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OpenSong> {
    Ok(OpenSong {
        id: get_id(r, 0)?,
        import: get_id(r, 1)?,
        owner: get_id(r, 2)?,
        recording: r.get(3)?,
        request: get_opt_id(r, 4)?,
        song: wanted(r, 5)?,
    })
}

pub fn open(c: &Connection) -> Result<Vec<OpenSong>> {
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only fixed text of this file is put in)
            "{OPEN} WHERE s.state <> 'here' AND p.playlist_id IS NOT NULL ORDER BY p.id, s.gap, s.ord"
        ))
        .db()?;
    st.query_map([], open_row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn next(c: &Connection) -> Result<Vec<OpenSong>> {
    let groups: Vec<Id> = c
        .prepare_cached(
            "SELECT id FROM playlist_import WHERE group_state <> 'none' ORDER BY asked_at, id",
        )
        .db()?
        .query_map([], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only fixed text of this file is put in)
            "{OPEN} WHERE p.id = ?1 AND s.state = 'waiting' AND s.approved = 1 ORDER BY s.gap, s.ord LIMIT 1"
        ))
        .db()?;
    let mut out = Vec::new();
    for g in groups {
        out.extend(st.query_row([idb(&g)], open_row).optional().db()?);
    }
    Ok(out)
}

pub fn young_requests(c: &Connection, since: i64) -> Result<u32> {
    c.query_row(
        &format!(
            "SELECT COUNT(*) FROM music_request r WHERE r.created_at >= ?1 AND r.state IN ('approved', 'processing') \
             AND NOT {} AND EXISTS (SELECT 1 FROM playlist_import_song s WHERE s.request_id = r.id AND s.own = 1)",
            nothing_found()
        ),
        [since],
        |r| r.get(0),
    )
    .db()
}

pub fn needless_requests(c: &Connection) -> Result<Vec<(Id, Id)>> {
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only fixed text of this file is put in)
            "SELECT p.user_id, r.id FROM playlist_import_song s JOIN playlist_import p ON p.id = s.import_id \
             JOIN music_request r ON r.id = s.request_id WHERE s.state = 'here' AND s.own = 1 \
             AND (r.state IN ('pending', 'approved', 'failed') OR {})",
            nothing_found()
        ))
        .db()?;
    let rows = st
        .query_map([], |r| Ok((get_id(r, 0)?, get_id(r, 1)?)))
        .db()?;
    rows.collect::<rusqlite::Result<_>>().db()
}

pub fn in_group(c: &Connection, request: Id) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM playlist_import_song WHERE request_id = ?1 AND own = 1)",
        [idb(&request)],
        |r| r.get(0),
    )
    .db()
}

// ---- asking ----

pub fn ask(tx: &mut Tx<'_>, import: Id, by: Option<Id>, now: i64) -> Result<u32> {
    // A yes belongs to the song it was given for. Who said no to one of them is asked again.
    let n = tx
        .conn()
        .execute(
            "UPDATE playlist_import_song SET state = 'waiting', asked = 1, \
               approved = CASE WHEN ?2 THEN 1 WHEN EXISTS (SELECT 1 FROM music_request r \
                 WHERE r.id = request_id AND r.state = 'declined') THEN 0 ELSE approved END \
             WHERE import_id = ?1 AND (state IN ('missing', 'unknown') OR (state = 'asked' AND NOT EXISTS \
               (SELECT 1 FROM music_request r WHERE r.id = request_id AND r.state NOT IN ('failed', 'declined'))))",
            params![idb(&import), by.is_some()],
        )
        .db()?;
    if n > 0 {
        if by.is_some() {
            approve_waiting(tx, import)?;
        }
        tx.conn()
            .execute(
                "UPDATE playlist_import SET group_state = CASE WHEN EXISTS (SELECT 1 FROM playlist_import_song s \
                   WHERE s.import_id = ?1 AND s.state = 'waiting' AND s.approved = 0) THEN 'pending' ELSE 'running' END, \
                 approved_by = COALESCE(?2, approved_by), held = NULL, \
                 asked_at = MAX(?3, COALESCE(asked_at + 1, ?3)) WHERE id = ?1",
                params![idb(&import), by.as_ref().map(idb), now],
            )
            .db()?;
    }
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

fn approve_waiting(tx: &Tx<'_>, import: Id) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE playlist_import_song SET approved = 1 WHERE import_id = ?1 AND state = 'waiting'",
            [idb(&import)],
        )
        .db()?;
    Ok(())
}

pub fn approve(tx: &mut Tx<'_>, import: Id, by: Id, seen: Option<i64>) -> Result<()> {
    let asked: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT asked_at FROM playlist_import WHERE id = ?1 AND group_state = 'pending'",
            [idb(&import)],
            |r| r.get(0),
        )
        .optional()
        .db()?
        .flatten();
    if seen.is_some() && asked.is_some() && seen != asked {
        return Err(EngineError::Conflict {
            code: REQUEST_CHANGED,
            message: "Inzwischen sind Songs dazugekommen.".into(),
        });
    }
    let n = tx
        .conn()
        .execute(
            "UPDATE playlist_import SET group_state = 'running', approved_by = ?2, held = NULL \
             WHERE id = ?1 AND group_state = 'pending'",
            params![idb(&import), idb(&by)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    approve_waiting(tx, import)
}

pub fn set_held(tx: &mut Tx<'_>, import: Id, held: Option<Held>) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE playlist_import SET held = ?2 WHERE id = ?1",
            params![idb(&import), held.map(Held::as_str)],
        )
        .db()?;
    Ok(())
}

pub fn stop(tx: &mut Tx<'_>, import: Id, state: GroupState) -> Result<Vec<Id>> {
    let n = tx
        .conn()
        .execute(
            "UPDATE playlist_import SET group_state = ?2, held = NULL WHERE id = ?1",
            params![idb(&import), state.as_str()],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    let own: Vec<Id> = {
        let mut st = tx
            .conn()
            .prepare_cached(
                "SELECT r.id FROM playlist_import_song s JOIN music_request r ON r.id = s.request_id \
                 WHERE s.import_id = ?1 AND s.own = 1 AND s.state = 'asked' \
                 AND r.state NOT IN ('available', 'partially_available')",
            )
            .db()?;
        st.query_map([idb(&import)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    tx.conn()
        .execute(
            "UPDATE playlist_import_song SET state = 'missing' WHERE import_id = ?1 AND state IN ('waiting', 'unknown') \
             AND NOT (?2 AND approved = 1)",
            params![idb(&import), state == GroupState::Declined],
        )
        .db()?;
    if state == GroupState::None {
        tx.conn()
            .execute(
                "UPDATE playlist_import_song SET asked = 0, approved = 0 WHERE import_id = ?1",
                [idb(&import)],
            )
            .db()?;
    }
    Ok(own)
}

/// Only a song that still waits: somebody may have stopped the group in the same moment. Then nothing is written and the
/// answer is `NotFound`.
pub fn song_asked(tx: &mut Tx<'_>, song: Id, state: SongState, a: &AskedSong) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE playlist_import_song SET state = ?2, recording = COALESCE(?3, recording), \
             request_id = COALESCE(?4, request_id), own = CASE WHEN ?4 IS NULL THEN own ELSE ?5 END \
             WHERE id = ?1 AND state = 'waiting'",
            params![
                idb(&song),
                state.as_str(),
                a.recording,
                a.request.as_ref().map(idb),
                a.own
            ],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn tidy(tx: &mut Tx<'_>) -> Result<()> {
    // Nobody waits for the songs of a deleted playlist any more.
    for sql in [
        "UPDATE playlist_import SET group_state = CASE WHEN EXISTS (SELECT 1 FROM playlist_import_song s \
             WHERE s.import_id = playlist_import.id AND s.approved = 1) THEN 'running' ELSE 'none' END \
           WHERE playlist_id IS NULL AND group_state IN ('pending', 'declined')",
        "UPDATE playlist_import_song SET state = 'missing', asked = 0 WHERE state = 'waiting' \
           AND import_id IN (SELECT id FROM playlist_import WHERE playlist_id IS NULL)",
        "DELETE FROM playlist_import WHERE playlist_id IS NULL AND NOT EXISTS \
           (SELECT 1 FROM playlist_import_song s JOIN music_request r ON r.id = s.request_id \
            WHERE s.import_id = playlist_import.id AND s.own = 1)",
    ] {
        tx.conn().execute(sql, []).db()?;
    }
    Ok(())
}
