//! The inbox: notices, per-person choices, notice devices. Static SQL, bound
//! values only. Every read and write names the user, so a foreign row is never reachable.

use engine_domain::notice::{
    DEVICES_PER_PERSON, DevicePush, NewNotice, Notice, NoticeDevice, NoticePref, NoticeSubject,
    PUSH_GRACE_MS, PUSH_HOLD_MAX_MS, PushJob, title_key,
};
use engine_domain::{EngineError, Id, NotifyEvent, Result};
use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, user_id, event, item_id, request_id, issue_id, title_key, args, created_at, read_at"
    };
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Notice>> {
    let event: String = r.get(2)?;
    let args: String = r.get(7)?;
    // A row of an event this version does not know (a downgrade) is skipped.
    let Some(event) = NotifyEvent::parse_stored(&event) else {
        return Ok(None);
    };
    Ok(Some(Notice {
        id: r.get(0)?,
        user_id: get_id(r, 1)?,
        event,
        item_id: get_opt_id(r, 3)?,
        request_id: get_opt_id(r, 4)?,
        issue_id: get_opt_id(r, 5)?,
        title_key: r.get(6)?,
        args: serde_json::from_str(&args).unwrap_or(serde_json::Value::Null),
        created_at: r.get(8)?,
        read_at: r.get(9)?,
    }))
}

fn collect(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Notice>> {
    let mut st = c.prepare_cached(sql).db()?;
    let rows = st.query_map(p, row).db()?;
    let mut out = Vec::new();
    for r in rows {
        if let Some(n) = r.db()? {
            out.push(n);
        }
    }
    Ok(out)
}

pub fn insert(tx: &mut Tx<'_>, n: &NewNotice) -> Result<Option<Notice>> {
    let args = serde_json::to_string(&n.args).map_err(|e| EngineError::Db(e.to_string()))?;
    let key = title_key(n.event);
    let changed = tx
        .conn()
        .execute(
            // The number is the time in milliseconds, or the one after the last. Counted up alone, a database
            // that comes back from a backup would give the same numbers out again, and an app that is
            // already past them would never hear of those notices.
            "INSERT OR IGNORE INTO notice(id, user_id, event, item_id, request_id, issue_id, title_key, args, created_at) \
             VALUES (max(?8, (SELECT coalesce(max(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'notice')), \
                     ?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                idb(&n.user_id),
                n.event.as_str(),
                n.item_id.as_ref().map(|i| idb(i).to_vec()),
                n.request_id.as_ref().map(|i| idb(i).to_vec()),
                n.issue_id.as_ref().map(|i| idb(i).to_vec()),
                key,
                args,
                n.created_at
            ],
        )
        .db()?;
    if changed == 0 {
        return Ok(None);
    }
    let id = tx.conn().last_insert_rowid();
    Ok(Some(Notice {
        id,
        user_id: n.user_id,
        event: n.event,
        item_id: n.item_id,
        request_id: n.request_id,
        issue_id: n.issue_id,
        title_key: key,
        args: n.args.clone(),
        created_at: n.created_at,
        read_at: None,
    }))
}

pub fn list_before(c: &Connection, user: Id, before: i64, limit: u32) -> Result<Vec<Notice>> {
    collect(
        c,
        concat!(
            "SELECT ",
            cols!(),
            " FROM notice WHERE user_id = ?1 AND id < ?2 AND ifnull(read_at, 0) >= 0 ORDER BY id DESC LIMIT ?3"
        ),
        params![idb(&user), before, limit],
    )
}

pub fn list_after(c: &Connection, user: Id, after: i64, limit: u32) -> Result<Vec<Notice>> {
    collect(
        c,
        concat!(
            "SELECT ",
            cols!(),
            " FROM notice WHERE user_id = ?1 AND id > ?2 AND ifnull(read_at, 0) >= 0 ORDER BY id ASC LIMIT ?3"
        ),
        params![idb(&user), after, limit],
    )
}

pub fn unread_count(c: &Connection, user: Id) -> Result<u32> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM notice WHERE user_id = ?1 AND read_at IS NULL",
            [idb(&user)],
            |r| r.get(0),
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn unread(c: &Connection, user: Id) -> Result<Vec<Notice>> {
    collect(
        c,
        concat!(
            "SELECT ",
            cols!(),
            " FROM notice WHERE user_id = ?1 AND read_at IS NULL ORDER BY id"
        ),
        [idb(&user)],
    )
}

fn json_ids(ids: &[i64]) -> Result<String> {
    serde_json::to_string(ids).map_err(|e| EngineError::Db(e.to_string()))
}

/// Four statements for any number of notices: requests, music requests, issues, titles to delete (their id stands in
/// `request_id`, and the owner is the reader when they asked; else the entry itself, which is nobody).
pub fn notice_subjects(c: &Connection, ids: &[i64]) -> Result<HashMap<i64, NoticeSubject>> {
    let ids = json_ids(ids)?;
    let mut out: HashMap<i64, NoticeSubject> = HashMap::new();
    for sql in [
        "SELECT n.id, r.user_id, i.id FROM notice n JOIN request r ON r.id = n.request_id \
         LEFT JOIN provider_ref p ON (p.provider = 'tmdb' AND p.external_id = CAST(r.tmdb_id AS TEXT)) \
           OR (p.provider = 'tvdb' AND p.external_id = CAST(r.tvdb_id AS TEXT)) \
         LEFT JOIN item i ON i.id = p.item_id AND i.kind = CASE r.media_kind WHEN 'movie' THEN 'movie' ELSE 'series' END \
         WHERE n.id IN (SELECT value FROM json_each(?1))",
        "SELECT n.id, r.user_id, i.id FROM notice n JOIN music_request r ON r.id = n.request_id \
         LEFT JOIN provider_ref p ON p.external_id = r.mbid AND p.provider IN \
           ('musicbrainz_release_group', 'musicbrainz_artist', 'musicbrainz_track', 'musicbrainz_recording') \
         LEFT JOIN item i ON i.id = p.item_id AND i.kind = r.kind \
         WHERE n.id IN (SELECT value FROM json_each(?1))",
        "SELECT n.id, r.user_id, i.id FROM notice n JOIN issue r ON r.id = n.issue_id \
         LEFT JOIN provider_ref p ON p.provider = 'tmdb' AND p.external_id = CAST(r.tmdb_id AS TEXT) \
         LEFT JOIN item i ON i.id = p.item_id AND i.kind = CASE r.media_kind WHEN 'movie' THEN 'movie' ELSE 'series' END \
         WHERE n.id IN (SELECT value FROM json_each(?1))",
        "SELECT n.id, COALESCE((SELECT p.user_id FROM delete_ask_person p WHERE p.ask_id = a.id AND p.user_id = n.user_id), a.id), i.id \
         FROM notice n JOIN delete_ask a ON a.id = n.request_id \
         LEFT JOIN item i ON i.id = a.item_id OR i.id IN (SELECT p.item_id FROM delete_ask_person p WHERE p.ask_id = a.id) \
         WHERE n.id IN (SELECT value FROM json_each(?1))",
    ] {
        let mut st = c.prepare_cached(sql).db()?;
        let rows = st
            .query_map([&ids], |r| {
                Ok((r.get::<_, i64>(0)?, get_id(r, 1)?, get_opt_id(r, 2)?))
            })
            .db()?;
        for r in rows {
            let (notice, owner, copy) = r.db()?;
            out.entry(notice)
                .or_insert_with(|| NoticeSubject {
                    owner,
                    copies: Vec::new(),
                })
                .copies
                .extend(copy);
        }
    }
    Ok(out)
}

/// All or nothing: one id that is not the user's makes the whole call NotFound.
fn own(tx: &Tx<'_>, user: Id, ids: &[i64]) -> Result<()> {
    for id in ids {
        let own: Option<i64> = tx
            .conn()
            .query_row(
                "SELECT 1 FROM notice WHERE id = ?1 AND user_id = ?2",
                params![id, idb(&user)],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        if own.is_none() {
            return Err(EngineError::NotFound);
        }
    }
    Ok(())
}

pub fn mark_read(tx: &mut Tx<'_>, user: Id, ids: &[i64], at: i64) -> Result<()> {
    own(tx, user, ids)?;
    for id in ids {
        tx.conn()
            .execute(
                "UPDATE notice SET read_at = ?3 WHERE id = ?1 AND user_id = ?2 AND read_at IS NULL",
                params![id, idb(&user), at],
            )
            .db()?;
    }
    Ok(())
}

/// The row stays until it is pruned, read at a time below zero: gone, it would be written anew the next time the
/// same state is announced. The lists leave it out, and nothing that is unread can be it.
pub fn remove(tx: &mut Tx<'_>, user: Id, ids: &[i64], at: i64) -> Result<()> {
    own(tx, user, ids)?;
    for id in ids {
        tx.conn()
            .execute(
                "UPDATE notice SET read_at = -max(?3, 1) WHERE id = ?1 AND user_id = ?2 AND ifnull(read_at, 0) >= 0",
                params![id, idb(&user), at],
            )
            .db()?;
    }
    Ok(())
}

pub fn mark_all_read(tx: &mut Tx<'_>, user: Id, at: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute(
            "UPDATE notice SET read_at = ?2 WHERE user_id = ?1 AND read_at IS NULL",
            params![idb(&user), at],
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn prune_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute("DELETE FROM notice WHERE created_at < ?1", [before])
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn prefs(c: &Connection, user: Id) -> Result<Vec<NoticePref>> {
    let mut st = c
        .prepare_cached("SELECT event, inbox, alert FROM notice_pref WHERE user_id = ?1")
        .db()?;
    let rows = st
        .query_map([idb(&user)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .db()?;
    let mut out = Vec::new();
    for r in rows {
        let (e, inbox, alert) = r.db()?;
        if let Some(event) = NotifyEvent::parse_notice(&e) {
            out.push(NoticePref {
                event,
                inbox: inbox != 0,
                alert: alert != 0,
            });
        }
    }
    Ok(out)
}

pub fn set_prefs(tx: &mut Tx<'_>, user: Id, prefs: &[NoticePref]) -> Result<()> {
    for p in prefs {
        tx.conn()
            .execute(
                "INSERT INTO notice_pref(user_id, event, inbox, alert) VALUES (?1,?2,?3,?4) \
                 ON CONFLICT(user_id, event) DO UPDATE SET inbox = excluded.inbox, alert = excluded.alert",
                params![idb(&user), p.event.as_str(), p.inbox, p.alert],
            )
            .db()?;
    }
    Ok(())
}

macro_rules! dev_cols {
    () => {
        "id, user_id, platform, app, name, token_hash, created_at, last_seen_at, lang, session_id, \
         push_handle, push_key, push_set_at, delivered_upto, delivered_at"
    };
}

fn device(r: &rusqlite::Row<'_>) -> rusqlite::Result<NoticeDevice> {
    Ok(NoticeDevice {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        platform: r.get(2)?,
        app: r.get(3)?,
        name: r.get(4)?,
        token_hash: r.get(5)?,
        created_at: r.get(6)?,
        last_seen_at: r.get(7)?,
        lang: r.get(8)?,
        session_id: get_opt_id(r, 9)?,
        push: match (r.get(10)?, r.get(11)?, r.get(12)?) {
            (Some(handle), Some(key), Some(set_at)) => Some(DevicePush {
                handle,
                key,
                set_at,
            }),
            _ => None,
        },
        delivered_upto: r.get(13)?,
        delivered_at: r.get(14)?,
    })
}

pub fn add_device(tx: &mut Tx<'_>, d: &NoticeDevice) -> Result<()> {
    let session = d.session_id.as_ref().map(|i| idb(i).to_vec());
    tx.conn()
        .execute(
            "DELETE FROM notice_device WHERE session_id = ?1",
            [&session],
        )
        .db()?;
    tx.conn()
        .execute(
            "DELETE FROM notice_device WHERE id IN (SELECT id FROM notice_device WHERE user_id = ?1 \
             ORDER BY last_seen_at DESC, id LIMIT -1 OFFSET ?2)",
            params![idb(&d.user_id), DEVICES_PER_PERSON - 1],
        )
        .db()?;
    let push = d.push.as_ref();
    tx.conn()
        .execute(
            "INSERT INTO notice_device(id, user_id, platform, app, name, token_hash, created_at, last_seen_at, \
             lang, session_id, push_handle, push_key, push_set_at, delivered_upto, delivered_at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                idb(&d.id),
                idb(&d.user_id),
                d.platform,
                d.app,
                d.name,
                d.token_hash,
                d.created_at,
                d.last_seen_at,
                d.lang,
                session,
                push.map(|p| &p.handle),
                push.map(|p| &p.key),
                push.map(|p| p.set_at),
                d.delivered_upto,
                d.delivered_at
            ],
        )
        .db()?;
    Ok(())
}

pub fn devices(c: &Connection, user: Id) -> Result<Vec<NoticeDevice>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            dev_cols!(),
            " FROM notice_device WHERE user_id = ?1 ORDER BY created_at, id"
        ))
        .db()?;
    st.query_map([idb(&user)], device)
        .db()?
        .map(|r| r.db())
        .collect()
}

pub fn delete_device(tx: &mut Tx<'_>, user: Id, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "DELETE FROM notice_device WHERE id = ?1 AND user_id = ?2",
            params![idb(&id), idb(&user)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn device_by_token(c: &Connection, hash: &str) -> Result<Option<NoticeDevice>> {
    c.query_row(
        concat!(
            "SELECT ",
            dev_cols!(),
            " FROM notice_device WHERE token_hash = ?1"
        ),
        [hash],
        device,
    )
    .optional()
    .db()
}

pub fn touch_device(tx: &mut Tx<'_>, id: Id, at: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notice_device SET last_seen_at = ?2 WHERE id = ?1",
            params![idb(&id), at],
        )
        .db()?;
    Ok(())
}

pub fn device_by_session(c: &Connection, session: Id) -> Result<Option<NoticeDevice>> {
    c.query_row(
        concat!(
            "SELECT ",
            dev_cols!(),
            " FROM notice_device WHERE session_id = ?1"
        ),
        [idb(&session)],
        device,
    )
    .optional()
    .db()
}

fn device_by_id(c: &Connection, id: Id) -> Result<Option<NoticeDevice>> {
    c.query_row(
        concat!("SELECT ", dev_cols!(), " FROM notice_device WHERE id = ?1"),
        [idb(&id)],
        device,
    )
    .optional()
    .db()
}

pub fn prune_devices_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute(
            "DELETE FROM notice_device WHERE last_seen_at < ?1 AND NOT EXISTS \
             (SELECT 1 FROM device d WHERE d.id = notice_device.session_id AND d.last_seen_at >= ?1)",
            [before],
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

fn own_device(changed: usize) -> Result<()> {
    if changed == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

/// What waits for this phone is encrypted again: its language or its key changed.
fn seal_again(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notice_push SET envelope = NULL WHERE device_id = ?1",
            [idb(&id)],
        )
        .db()?;
    Ok(())
}

pub fn set_device_lang(tx: &mut Tx<'_>, user: Id, id: Id, lang: Option<&str>) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE notice_device SET lang = ?3 WHERE id = ?1 AND user_id = ?2",
            params![idb(&id), idb(&user), lang],
        )
        .db()?;
    own_device(n)?;
    seal_again(tx, id)
}

pub fn forget_holds(tx: &mut Tx<'_>, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notice_device SET push_hold_until = NULL WHERE push_hold_until IS NOT NULL",
            [],
        )
        .db()?;
    // Due at once, but not before an open app had its moment.
    tx.conn()
        .execute(
            "UPDATE notice_push SET attempt = 0, next_at = MIN(next_at, MAX(?1, created_at + ?2))",
            [now, PUSH_GRACE_MS],
        )
        .db()?;
    Ok(())
}

pub fn set_device_push(tx: &mut Tx<'_>, user: Id, id: Id, push: Option<&DevicePush>) -> Result<()> {
    let before: Option<String> = tx
        .conn()
        .query_row(
            "SELECT push_handle FROM notice_device WHERE id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .optional()
        .db()?
        .flatten();
    let n = tx
        .conn()
        .execute(
            // The right side still sees the old handle.
            "UPDATE notice_device SET push_handle = ?3, push_key = ?4, push_set_at = ?5, \
             push_hold_until = CASE WHEN push_handle IS ?3 THEN push_hold_until END \
             WHERE id = ?1 AND user_id = ?2",
            params![
                idb(&id),
                idb(&user),
                push.map(|p| &p.handle),
                push.map(|p| &p.key),
                push.map(|p| p.set_at)
            ],
        )
        .db()?;
    own_device(n)?;
    if let Some(p) = push {
        if before.as_ref() != Some(&p.handle) {
            tx.conn()
                .execute(
                    "UPDATE notice_push SET next_at = MIN(next_at, MAX(?1, created_at + ?2)) WHERE device_id = ?3",
                    params![p.set_at, PUSH_GRACE_MS, idb(&id)],
                )
                .db()?;
        }
        return seal_again(tx, id);
    }
    tx.conn()
        .execute("DELETE FROM notice_push WHERE device_id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}

pub fn forget_device_push(tx: &mut Tx<'_>, id: Id, handle: &str) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE notice_device SET push_handle = NULL, push_key = NULL, push_set_at = NULL \
             WHERE id = ?1 AND push_handle = ?2",
            params![idb(&id), handle],
        )
        .db()?;
    if n > 0 {
        tx.conn()
            .execute("DELETE FROM notice_push WHERE device_id = ?1", [idb(&id)])
            .db()?;
    }
    Ok(())
}

pub fn ack_device(tx: &mut Tx<'_>, device: Id, id: i64, at: i64) -> Result<bool> {
    let own: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM notice n JOIN notice_device d ON d.user_id = n.user_id WHERE n.id = ?1 AND d.id = ?2",
            params![id, idb(&device)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if own.is_none() {
        return Ok(false);
    }
    // The time stays the one of the first word about the newest notice.
    ack_read(tx, device, &[id], at)?;
    Ok(true)
}

pub fn ack_read(tx: &mut Tx<'_>, device: Id, ids: &[i64], at: i64) -> Result<()> {
    let json = json_ids(ids)?;
    tx.conn()
        .execute(
            "UPDATE notice_device SET delivered_upto = m.id, delivered_at = ?3 FROM \
             (SELECT MAX(n.id) AS id FROM notice n JOIN notice_device d ON d.user_id = n.user_id \
              WHERE d.id = ?1 AND n.id IN (SELECT value FROM json_each(?2))) AS m \
             WHERE notice_device.id = ?1 AND delivered_upto < m.id",
            params![idb(&device), json, at],
        )
        .db()?;
    for sql in [
        "DELETE FROM notice_push WHERE device_id = ?1 AND notice_id IN (SELECT value FROM json_each(?2))",
        "DELETE FROM notice_withheld WHERE device_id = ?1 AND notice_id IN (SELECT value FROM json_each(?2))",
    ] {
        tx.conn().execute(sql, params![idb(&device), json]).db()?;
    }
    Ok(())
}

pub fn withhold(tx: &mut Tx<'_>, device: Id, ids: &[i64]) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT OR IGNORE INTO notice_withheld(device_id, notice_id) \
             SELECT d.id, n.id FROM notice_device d JOIN notice n ON n.user_id = d.user_id \
             WHERE d.id = ?1 AND n.id IN (SELECT value FROM json_each(?2))",
            params![idb(&device), json_ids(ids)?],
        )
        .db()?;
    Ok(())
}

pub fn withheld(c: &Connection, device: Id) -> Result<Vec<Notice>> {
    collect(
        c,
        concat!(
            "SELECT ",
            cols!(),
            " FROM notice WHERE read_at IS NULL AND id IN \
             (SELECT notice_id FROM notice_withheld WHERE device_id = ?1) ORDER BY id"
        ),
        [idb(&device)],
    )
}

pub fn times(
    c: &Connection,
    user: Id,
    event: NotifyEvent,
    since: i64,
    now: i64,
) -> Result<Vec<i64>> {
    let mut st = c
        .prepare_cached(
            "SELECT created_at FROM notice WHERE user_id = ?1 AND event = ?2 \
             AND created_at BETWEEN ?3 AND ?4 ORDER BY created_at",
        )
        .db()?;
    st.query_map(params![idb(&user), event.as_str(), since, now], |r| {
        r.get(0)
    })
    .db()?
    .map(|r| r.db())
    .collect()
}

pub fn queue_push(tx: &mut Tx<'_>, user: Id, notice: i64, now: i64, next_at: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute(
            "INSERT OR IGNORE INTO notice_push(notice_id, device_id, created_at, next_at) \
             SELECT ?2, id, ?3, MAX(?4, CASE WHEN push_hold_until <= ?3 + ?5 THEN push_hold_until ELSE 0 END) \
             FROM notice_device WHERE user_id = ?1 AND push_handle IS NOT NULL",
            params![idb(&user), notice, now, next_at, PUSH_HOLD_MAX_MS],
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn due_pushes(
    c: &Connection,
    now: i64,
    after: Option<(i64, Id)>,
    limit: u32,
) -> Result<Vec<(i64, Id)>> {
    let (notice, device) = after.unwrap_or((i64::MIN, Id::from_bytes([0; 16])));
    let mut st = c
        .prepare_cached(
            "SELECT notice_id, device_id FROM notice_push \
             WHERE (next_at <= ?1 OR next_at > ?5) AND (notice_id, device_id) > (?2, ?3) \
             ORDER BY notice_id, device_id LIMIT ?4",
        )
        .db()?;
    let longest = now.saturating_add(PUSH_HOLD_MAX_MS);
    st.query_map(params![now, notice, idb(&device), limit, longest], |r| {
        Ok((r.get(0)?, get_id(r, 1)?))
    })
    .db()?
    .map(|r| r.db())
    .collect()
}

pub fn push_job(c: &Connection, notice: i64, device: Id) -> Result<Option<PushJob>> {
    let queued: Option<(u32, Option<String>)> = c
        .query_row(
            "SELECT attempt, envelope FROM notice_push WHERE notice_id = ?1 AND device_id = ?2",
            params![notice, idb(&device)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .db()?;
    let Some((attempt, envelope)) = queued else {
        return Ok(None);
    };
    let row = collect(
        c,
        concat!("SELECT ", cols!(), " FROM notice WHERE id = ?1"),
        [notice],
    )?
    .pop();
    Ok(match (row, device_by_id(c, device)?) {
        (Some(notice), Some(device)) => Some(PushJob {
            notice,
            device,
            attempt,
            envelope,
        }),
        _ => None,
    })
}

pub fn next_push_after(c: &Connection, now: i64) -> Result<Option<i64>> {
    c.query_row(
        "SELECT MIN(next_at) FROM notice_push WHERE next_at > ?1",
        [now],
        |r| r.get(0),
    )
    .db()
}

pub fn save_push_envelope(
    tx: &mut Tx<'_>,
    notice: i64,
    to: &NoticeDevice,
    envelope: &str,
) -> Result<bool> {
    let push = to.push.as_ref();
    let n = tx
        .conn()
        .execute(
            "UPDATE notice_push SET envelope = ?3 WHERE notice_id = ?1 AND device_id = ?2 AND EXISTS \
             (SELECT 1 FROM notice_device d WHERE d.id = ?2 AND d.push_handle = ?4 AND d.push_key = ?5 \
              AND d.lang IS ?6)",
            params![
                notice,
                idb(&to.id),
                envelope,
                push.map(|p| &p.handle),
                push.map(|p| &p.key),
                to.lang
            ],
        )
        .db()?;
    Ok(n > 0)
}

pub fn retry_push(
    tx: &mut Tx<'_>,
    notice: i64,
    device: Id,
    attempt: u32,
    next_at: i64,
) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notice_push SET attempt = ?3, next_at = ?4 WHERE notice_id = ?1 AND device_id = ?2",
            params![notice, idb(&device), attempt, next_at],
        )
        .db()?;
    Ok(())
}

pub fn hold_pushes(tx: &mut Tx<'_>, device: Id, until: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notice_device SET push_hold_until = ?2 WHERE id = ?1",
            params![idb(&device), until],
        )
        .db()?;
    tx.conn()
        .execute(
            "UPDATE notice_push SET next_at = ?2 WHERE device_id = ?1 AND next_at < ?2",
            params![idb(&device), until],
        )
        .db()?;
    Ok(())
}

pub fn drop_push(tx: &mut Tx<'_>, notice: i64, device: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM notice_push WHERE notice_id = ?1 AND device_id = ?2",
            params![notice, idb(&device)],
        )
        .db()?;
    Ok(())
}

pub fn drop_pushes_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute("DELETE FROM notice_push WHERE created_at < ?1", [before])
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Users who follow a series: it is a favourite, or they played or started an episode of it
/// since `since` (Unix ms). The caller leaves out disabled users.
pub fn series_followers(c: &Connection, series: Id, since: i64) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached(
            "SELECT DISTINCT d.user_id FROM user_item_data d \
             WHERE ( \
               (d.is_favorite = 1 AND d.content_key = (SELECT content_key FROM item WHERE id = ?1)) \
               OR ((d.played = 1 OR d.position_ms > 0) AND d.last_played_at >= ?2 AND d.content_key IN ( \
                    SELECT e.content_key FROM item e JOIN item s ON e.parent_id = s.id \
                    WHERE s.parent_id = ?1 AND e.kind = 'episode')))",
        )
        .db()?;
    let rows = st
        .query_map(params![idb(&series), since], |r| get_id(r, 0))
        .db()?;
    rows.map(|r| r.db()).collect()
}
