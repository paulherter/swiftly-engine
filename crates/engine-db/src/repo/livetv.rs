//! Live TV rows (LIVE-1): tuners, guide sources, channels, programmes. Own tables; a library
//! scan never touches them. An upsert keeps the id of an existing channel.

use std::collections::HashMap;

use engine_domain::{EngineError, Id, Result};
use engine_livetv::xmltv::XmlChannel;
use engine_livetv::{Channel, ChannelRow, GuideSource, Health, ProgramRow, ProgramTime, Tuner};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

const SEP: char = '\u{1f}';

/// A channel its playlist left out keeps its row this long (0059).
const GONE_KEEP_MS: i64 = 30 * 24 * 3_600_000;
/// The most that counts between two readings of a playlist (they are seven days apart at most): a
/// clock that jumps ahead does not make a channel old.
const GONE_STEP_MS: i64 = 8 * 24 * 3_600_000;
/// So many of them per tuner. A provider that changes every address each day would fill the
/// database otherwise.
const GONE_MAX: i64 = 10_000;

/// The channels that are there; every reader asks with it.
macro_rules! there {
    () => {
        "id NOT IN (SELECT channel_id FROM live_channel_gone)"
    };
}

pub fn tuners(c: &Connection) -> Result<Vec<Tuner>> {
    let mut st = c
        .prepare_cached(
            "SELECT t.id, t.name, t.source, t.allow_private, t.refresh_minutes, t.last_ok, t.last_error, \
             (SELECT COUNT(*) FROM live_channel c WHERE c.tuner_id = t.id) - \
             (SELECT COUNT(*) FROM live_channel_gone g CROSS JOIN live_channel c ON c.id = g.channel_id \
              WHERE c.tuner_id = t.id), \
             (SELECT preset FROM live_preset_tuner p WHERE p.tuner_id = t.id), t.allow_overlay \
             FROM live_tuner t ORDER BY lower(t.name), t.id",
        )
        .db()?;
    st.query_map([], |r| {
        Ok(Tuner {
            id: get_id(r, 0)?,
            name: r.get(1)?,
            source: r.get(2)?,
            allow_private: r.get::<_, i64>(3)? != 0,
            allow_overlay: r.get::<_, i64>(9)? != 0,
            refresh_minutes: r.get(4)?,
            last_ok: r.get(5)?,
            last_error: r.get(6)?,
            channel_count: r.get(7)?,
            preset: r.get(8)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn add_tuner(tx: &mut Tx<'_>, t: &Tuner) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO live_tuner(id, name, source, allow_private, refresh_minutes, allow_overlay) VALUES (?1,?2,?3,?4,?5,?6)",
            params![idb(&t.id), t.name, t.source, i64::from(t.allow_private), t.refresh_minutes, i64::from(t.allow_overlay)],
        )
        .db()?;
    if let Some(p) = &t.preset {
        tx.conn()
            .execute(
                "INSERT INTO live_preset_tuner(tuner_id, preset) VALUES (?1,?2)",
                params![idb(&t.id), p],
            )
            .db()?;
    }
    Ok(())
}

pub fn change_tuner(tx: &mut Tx<'_>, t: &Tuner) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE live_tuner SET name = ?2, source = ?3, allow_overlay = ?4 WHERE id = ?1",
            params![idb(&t.id), t.name, t.source, i64::from(t.allow_overlay)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn remove_tuner(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM live_tuner WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn set_status(
    tx: &mut Tx<'_>,
    table: &str,
    id: Id,
    now: i64,
    error: Option<String>,
) -> Result<()> {
    // The table name is one of two fixed words, never user input.
    let sql = if table == "tuner" {
        "UPDATE live_tuner SET last_ok = CASE WHEN ?3 IS NULL THEN ?2 ELSE last_ok END, last_error = ?3 WHERE id = ?1"
    } else {
        "UPDATE live_guide SET last_ok = CASE WHEN ?3 IS NULL THEN ?2 ELSE last_ok END, last_error = ?3 WHERE id = ?1"
    };
    tx.conn().execute(sql, params![idb(&id), now, error]).db()?;
    Ok(())
}

pub fn guides(c: &Connection) -> Result<Vec<GuideSource>> {
    let mut st = c
        .prepare_cached(
            "SELECT g.id, g.name, g.source, g.refresh_minutes, g.last_ok, g.last_error, \
             (SELECT COUNT(*) FROM live_program p WHERE p.source_id = g.id), \
             c.preset, c.fallback_of, COALESCE(c.position, 0), COALESCE(c.min_channels, 1) \
             FROM live_guide g LEFT JOIN live_guide_chain c ON c.guide_id = g.id \
             ORDER BY lower(g.name), g.id",
        )
        .db()?;
    st.query_map([], |r| {
        Ok(GuideSource {
            id: get_id(r, 0)?,
            name: r.get(1)?,
            source: r.get(2)?,
            refresh_minutes: r.get(3)?,
            last_ok: r.get(4)?,
            last_error: r.get(5)?,
            program_count: r.get(6)?,
            preset: r.get(7)?,
            fallback_of: get_opt_id(r, 8)?,
            position: r.get(9)?,
            min_channels: r.get(10)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn add_guide(tx: &mut Tx<'_>, g: &GuideSource) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO live_guide(id, name, source, refresh_minutes) VALUES (?1,?2,?3,?4)",
            params![idb(&g.id), g.name, g.source, g.refresh_minutes],
        )
        .db()?;
    if g.preset.is_some() || g.fallback_of.is_some() || g.position != 0 || g.min_channels != 1 {
        tx.conn()
            .execute(
                "INSERT INTO live_guide_chain(guide_id, preset, fallback_of, position, min_channels) \
                 VALUES (?1,?2,?3,?4,?5)",
                params![
                    idb(&g.id),
                    g.preset,
                    g.fallback_of.as_ref().map(idb),
                    g.position,
                    g.min_channels
                ],
            )
            .db()?;
    }
    Ok(())
}

pub fn change_guide(tx: &mut Tx<'_>, g: &GuideSource) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE live_guide SET name = ?2, source = ?3 WHERE id = ?1",
            params![idb(&g.id), g.name, g.source],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

/// Forgets links to guide channels that are gone, so the playlist's own id counts again.
fn drop_stale_links(tx: &mut Tx<'_>) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE live_channel SET guide_link = NULL WHERE guide_link IS NOT NULL \
             AND guide_link NOT IN (SELECT xml_id FROM live_guide_channel)",
            [],
        )
        .db()?;
    Ok(())
}

pub fn remove_guide(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    // The fallbacks of a primary go with it.
    tx.conn()
        .execute(
            "DELETE FROM live_guide WHERE id IN (SELECT guide_id FROM live_guide_chain WHERE fallback_of = ?1)",
            [idb(&id)],
        )
        .db()?;
    let n = tx
        .conn()
        .execute("DELETE FROM live_guide WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    drop_stale_links(tx)
}

pub fn channel_hashes(c: &Connection, tuner: Id) -> Result<HashMap<String, String>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT key, hash FROM live_channel WHERE tuner_id = ?1 AND ",
            there!()
        ))
        .db()?;
    st.query_map([idb(&tuner)], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// A number the way Jellyfin sorts it: digits first ("5.1" < "10"), the rest by name.
fn sort_number(n: Option<&str>) -> f64 {
    n.and_then(|n| n.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(1.0e9)
}

pub fn apply_channels(
    tx: &mut Tx<'_>,
    tuner: Id,
    upsert: &[ChannelRow],
    remove: &[String],
) -> Result<()> {
    let some_gone = any_gone(tx.conn(), tuner)?;
    for k in remove {
        tx.conn()
            .execute(
                "INSERT OR IGNORE INTO live_channel_gone(channel_id) \
                 SELECT id FROM live_channel WHERE tuner_id = ?1 AND key = ?2",
                params![idb(&tuner), k],
            )
            .db()?;
    }
    for c in upsert {
        tx.conn()
            .execute(
                "INSERT INTO live_channel(id, tuner_id, key, number, sort_number, name, logo, grp, url, xmltv_id, hash) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
                 ON CONFLICT(tuner_id, key) DO UPDATE SET number = excluded.number, \
                 sort_number = excluded.sort_number, name = excluded.name, logo = excluded.logo, \
                 grp = excluded.grp, url = excluded.url, xmltv_id = excluded.xmltv_id, hash = excluded.hash",
                params![
                    idb(&new_id()),
                    idb(&tuner),
                    c.key,
                    c.number,
                    sort_number(c.number.as_deref()),
                    c.name,
                    c.logo,
                    c.group,
                    c.url,
                    c.xmltv_id,
                    c.hash
                ],
            )
            .db()?;
        if some_gone {
            tx.conn()
                .execute(
                    "DELETE FROM live_channel_gone WHERE channel_id = \
                     (SELECT id FROM live_channel WHERE tuner_id = ?1 AND key = ?2)",
                    params![idb(&tuner), c.key],
                )
                .db()?;
        }
    }
    Ok(())
}

pub fn rename_channels(tx: &mut Tx<'_>, tuner: Id, keys: &[(String, String)]) -> Result<()> {
    for (old, new) in keys {
        tx.conn()
            .execute(
                "UPDATE OR IGNORE live_channel SET key = ?3 WHERE tuner_id = ?1 AND key = ?2",
                params![idb(&tuner), old, new],
            )
            .db()?;
    }
    Ok(())
}

pub fn any_gone(c: &Connection, tuner: Id) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM live_channel_gone g JOIN live_channel c ON c.id = g.channel_id \
         WHERE c.tuner_id = ?1)",
        [idb(&tuner)],
        |r| r.get(0),
    )
    .db()
}

pub fn sweep_channels(tx: &mut Tx<'_>, tuner: Id, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE live_channel_gone SET ms = ms + COALESCE(MAX(0, MIN(?2 - seen, ?3)), 0), seen = ?2 \
             WHERE channel_id IN (SELECT id FROM live_channel WHERE tuner_id = ?1)",
            params![idb(&tuner), now, GONE_STEP_MS],
        )
        .db()?;
    // Those that are missing longest go first.
    tx.conn()
        .execute(
            "DELETE FROM live_channel WHERE id IN (SELECT channel_id FROM ( \
                 SELECT g.channel_id, g.ms, ROW_NUMBER() OVER (ORDER BY g.ms, g.channel_id) AS place \
                 FROM live_channel_gone g JOIN live_channel c ON c.id = g.channel_id \
                 WHERE c.tuner_id = ?1) WHERE ms >= ?2 OR place > ?3)",
            params![idb(&tuner), GONE_KEEP_MS, GONE_MAX],
        )
        .db()?;
    Ok(())
}

macro_rules! chan_cols {
    () => {
        "id, tuner_id, key, number, name, logo, grp, url, COALESCE(NULLIF(guide_link, ''), xmltv_id), \
         COALESCE((SELECT p.geo_de FROM live_preset_channel p WHERE p.channel_id = live_channel.id), 0), \
         (SELECT h.state FROM live_channel_health h WHERE h.channel_id = live_channel.id), \
         (SELECT p.checked_at FROM live_preset_channel p WHERE p.channel_id = live_channel.id)"
    };
}

fn chan(r: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    Ok(Channel {
        id: get_id(r, 0)?,
        tuner: get_id(r, 1)?,
        key: r.get(2)?,
        number: r.get(3)?,
        name: r.get(4)?,
        logo: r.get(5)?,
        group: r.get(6)?,
        url: r.get(7)?,
        guide_id: r.get(8)?,
        geo_de: r.get::<_, i64>(9)? != 0,
        health: {
            let state: Option<String> = r.get(10)?;
            let checked: Option<i64> = r.get(11)?;
            match (state.as_deref(), checked) {
                (Some(s), _) => Health::parse(Some(s)),
                (None, Some(_)) => Health::Ok,
                (None, None) => Health::Unknown,
            }
        },
        health_at: r.get(11)?,
    })
}

pub fn channels(c: &Connection) -> Result<Vec<Channel>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            chan_cols!(),
            " FROM live_channel WHERE ",
            there!(),
            " ORDER BY sort_number, lower(name), id"
        ))
        .db()?;
    st.query_map([], chan)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn gone_channels(c: &Connection, tuner: Id) -> Result<Vec<Channel>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            chan_cols!(),
            " FROM live_channel WHERE tuner_id = ?1 AND NOT ",
            there!()
        ))
        .db()?;
    st.query_map([idb(&tuner)], chan)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn channel(c: &Connection, id: Id) -> Result<Option<Channel>> {
    c.query_row(
        concat!(
            "SELECT ",
            chan_cols!(),
            " FROM live_channel WHERE id = ?1 AND ",
            there!()
        ),
        [idb(&id)],
        chan,
    )
    .optional()
    .db()
}

pub fn set_channel_flags(tx: &mut Tx<'_>, tuner: Id, geo: &[(String, bool)]) -> Result<()> {
    for (url, g) in geo {
        tx.conn()
            .execute(
                "INSERT INTO live_preset_channel(channel_id, geo_de) \
                 SELECT id, ?3 FROM live_channel WHERE tuner_id = ?1 AND url = ?2 \
                 ON CONFLICT(channel_id) DO UPDATE SET geo_de = excluded.geo_de \
                 WHERE live_preset_channel.geo_de <> excluded.geo_de",
                params![idb(&tuner), url, i64::from(*g)],
            )
            .db()?;
    }
    Ok(())
}

pub fn set_channels_checked(tx: &mut Tx<'_>, ids: &[Id], now: i64) -> Result<()> {
    for id in ids {
        tx.conn()
            .execute(
                "INSERT INTO live_preset_channel(channel_id, checked_at) \
                 SELECT id, ?2 FROM live_channel WHERE id = ?1 \
                 ON CONFLICT(channel_id) DO UPDATE SET checked_at = excluded.checked_at",
                params![idb(id), now],
            )
            .db()?;
    }
    Ok(())
}

pub fn clear_guide(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    for sql in [
        "DELETE FROM live_program WHERE source_id = ?1",
        "DELETE FROM live_guide_channel WHERE source_id = ?1",
    ] {
        tx.conn().execute(sql, [idb(&id)]).db()?;
    }
    drop_stale_links(tx)
}

pub fn set_guide_links(tx: &mut Tx<'_>, links: &[(Id, String)]) -> Result<()> {
    for (id, g) in links {
        tx.conn()
            .execute(
                "UPDATE live_channel SET guide_link = ?2 WHERE id = ?1",
                params![idb(id), g],
            )
            .db()?;
    }
    Ok(())
}

pub fn program_hashes(c: &Connection, source: Id) -> Result<HashMap<Id, String>> {
    let mut st = c
        .prepare_cached("SELECT id, hash FROM live_program WHERE source_id = ?1")
        .db()?;
    st.query_map([idb(&source)], |r| Ok((get_id(r, 0)?, r.get(1)?)))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn apply_programs(
    tx: &mut Tx<'_>,
    source: Id,
    upsert: &[ProgramRow],
    remove: &[Id],
    guide_channels: &[XmlChannel],
) -> Result<()> {
    for id in remove {
        tx.conn()
            .execute("DELETE FROM live_program WHERE id = ?1", [idb(id)])
            .db()?;
    }
    for p in upsert {
        tx.conn()
            .execute(
                "INSERT INTO live_program(id, source_id, xml_channel, start_ms, end_ms, title, subtitle, overview, \
                 categories, icon, season, episode, is_new, is_repeat, hash) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15) \
                 ON CONFLICT(id) DO UPDATE SET end_ms = excluded.end_ms, title = excluded.title, \
                 subtitle = excluded.subtitle, overview = excluded.overview, categories = excluded.categories, \
                 icon = excluded.icon, season = excluded.season, episode = excluded.episode, \
                 is_new = excluded.is_new, is_repeat = excluded.is_repeat, hash = excluded.hash",
                params![
                    idb(&p.id),
                    idb(&source),
                    p.xml_channel,
                    p.start,
                    p.end,
                    p.title,
                    p.subtitle,
                    p.overview,
                    p.categories.join(&SEP.to_string()),
                    p.icon,
                    p.season,
                    p.episode,
                    i64::from(p.is_new),
                    i64::from(p.is_repeat),
                    p.hash
                ],
            )
            .db()?;
    }
    tx.conn()
        .execute(
            "DELETE FROM live_guide_channel WHERE source_id = ?1",
            [idb(&source)],
        )
        .db()?;
    for g in guide_channels {
        tx.conn()
            .execute(
                "INSERT OR REPLACE INTO live_guide_channel(source_id, xml_id, names, icon) VALUES (?1,?2,?3,?4)",
                params![idb(&source), g.id, g.names.join(&SEP.to_string()), g.icon],
            )
            .db()?;
    }
    drop_stale_links(tx)
}

pub fn guide_channels(c: &Connection) -> Result<Vec<XmlChannel>> {
    let mut st = c
        .prepare_cached(
            "SELECT xml_id, names, icon FROM live_guide_channel ORDER BY source_id, xml_id",
        )
        .db()?;
    st.query_map([], |r| {
        let names: String = r.get(1)?;
        Ok(XmlChannel {
            id: r.get(0)?,
            names: names
                .split(SEP)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect(),
            icon: r.get(2)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

macro_rules! prog_cols {
    () => {
        "id, source_id, xml_channel, start_ms, end_ms, title, subtitle, overview, categories, icon, season, episode, is_new, is_repeat, hash"
    };
}

fn prog(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProgramRow> {
    let cats: String = r.get(8)?;
    Ok(ProgramRow {
        id: get_id(r, 0)?,
        source: get_opt_id(r, 1)?.unwrap_or_default(),
        xml_channel: r.get(2)?,
        start: r.get(3)?,
        end: r.get(4)?,
        title: r.get(5)?,
        subtitle: r.get(6)?,
        // Rows from before the guide reader did this (or of a guide that is not reachable any more).
        overview: r
            .get::<_, Option<String>>(7)?
            .map(|o| engine_livetv::xmltv::written_escapes(&o)),
        categories: cats
            .split(SEP)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect(),
        icon: r.get(9)?,
        season: r.get(10)?,
        episode: r.get(11)?,
        is_new: r.get::<_, i64>(12)? != 0,
        is_repeat: r.get::<_, i64>(13)? != 0,
        hash: r.get(14)?,
    })
}

/// What the rules below need to know of a programme.
trait Airing {
    fn id(&self) -> Id;
    fn source(&self) -> Id;
    fn start(&self) -> i64;
    fn end(&mut self) -> &mut i64;
}

impl Airing for ProgramRow {
    fn id(&self) -> Id {
        self.id
    }
    fn source(&self) -> Id {
        self.source
    }
    fn start(&self) -> i64 {
        self.start
    }
    fn end(&mut self) -> &mut i64 {
        &mut self.end
    }
}

impl Airing for (ProgramTime, Id) {
    fn id(&self) -> Id {
        self.0.id
    }
    fn source(&self) -> Id {
        self.1
    }
    fn start(&self) -> i64 {
        self.0.start
    }
    fn end(&mut self) -> &mut i64 {
        &mut self.0.end
    }
}

pub fn programs(
    c: &Connection,
    guide_ids: &[String],
    min_end: i64,
    max_start: i64,
    limit: u32,
) -> Result<Vec<ProgramRow>> {
    let sql = concat!(
        "SELECT ",
        prog_cols!(),
        " FROM live_program WHERE xml_channel = ?1 AND end_ms > ?2 AND start_ms < ?3 ORDER BY start_ms, source_id"
    );
    let time = (min_end, max_start);
    Ok(soonest(c, sql, guide_ids, time, limit, false, |r, _| prog(r))?.1)
}

pub fn program_times(
    c: &Connection,
    guide_ids: &[String],
    min_end: i64,
    max_start: i64,
    keep: u32,
) -> Result<(Vec<usize>, Vec<ProgramTime>)> {
    let sql = "SELECT id, source_id, start_ms, end_ms FROM live_program \
               WHERE xml_channel = ?1 AND end_ms > ?2 AND start_ms < ?3 ORDER BY start_ms, source_id";
    let time = (min_end, max_start);
    let (counts, rows) = soonest(c, sql, guide_ids, time, keep, true, |r, guide| {
        let t = ProgramTime {
            id: get_id(r, 0)?,
            guide,
            start: r.get(2)?,
            end: r.get(3)?,
        };
        Ok((t, get_opt_id(r, 1)?.unwrap_or_default()))
    })?;
    Ok((counts, rows.into_iter().map(|(t, _)| t).collect()))
}

/// The soonest `limit` programmes of the guide ids in `time` (after the first, before the second), and how
/// many every id has. Without `all` an id is read only as far as needed, then its number is no total.
fn soonest<T: Airing>(
    c: &Connection,
    sql: &str,
    guide_ids: &[String],
    (min_end, max_start): (i64, i64),
    limit: u32,
    all: bool,
    row: impl Fn(&rusqlite::Row<'_>, usize) -> rusqlite::Result<T>,
) -> Result<(Vec<usize>, Vec<T>)> {
    let limit = limit as usize;
    // One query per id: the index (xml_channel, start_ms) answers each; a few hundred ids at most.
    let mut st = c.prepare_cached(sql).db()?;
    // Too many: the soonest of every channel stay, not all of the first channels.
    let cut = |out: &mut Vec<T>| {
        out.sort_by_key(|p| (p.start(), p.id()));
        out.truncate(limit);
    };
    let mut out: Vec<T> = Vec::new();
    let mut counts = Vec::with_capacity(guide_ids.len());
    for (i, g) in guide_ids.iter().enumerate() {
        let rows = st
            .query_map(params![g, min_end, max_start], |r| row(r, i))
            .db()?;
        let first = out.len();
        let mut count = 0;
        // Two guides may know the same channel: what overlaps the other one's programme is left out,
        // else everything stands there twice.
        let mut last: Option<(Id, i64)> = None;
        for r in rows {
            let mut p = r.db()?;
            let (source, start, end) = (p.source(), p.start(), *p.end());
            if last.is_some_and(|(other, end)| other != source && start < end) {
                continue;
            }
            // One that runs into the next of its own guide ends where that starts.
            if let Some((_, before)) = last
                && before > start
                && start <= min_end
            {
                // It is over already: it was the last one that counted.
                count -= 1;
                out.truncate(first + count.min(limit + 1));
            } else if out.len() - first == count
                && count > 0
                && let Some(before) = out.last_mut()
                && *before.end() > start
            {
                *before.end() = start;
            }
            last = Some((source, end));
            // One more than asked for: the last one's end depends on the next.
            if count > limit {
                if !all {
                    break;
                }
            } else {
                out.push(p);
            }
            count += 1;
        }
        counts.push(count);
        if out.len() > limit.saturating_mul(4) {
            cut(&mut out);
        }
    }
    cut(&mut out);
    Ok((counts, out))
}

pub fn programs_by_id(c: &Connection, ids: &[Id]) -> Result<Vec<ProgramRow>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            prog_cols!(),
            " FROM live_program WHERE id = ?1"
        ))
        .db()?;
    ids.iter()
        .filter_map(|id| st.query_row([idb(id)], prog).optional().transpose())
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn program(c: &Connection, id: Id) -> Result<Option<ProgramRow>> {
    c.query_row(
        concat!("SELECT ", prog_cols!(), " FROM live_program WHERE id = ?1"),
        [idb(&id)],
        prog,
    )
    .optional()
    .db()
}

pub fn guide_range(c: &Connection) -> Result<Option<(i64, i64)>> {
    c.query_row(
        "SELECT MIN(start_ms), MAX(end_ms) FROM live_program",
        [],
        |r| Ok(r.get::<_, Option<i64>>(0)?.zip(r.get::<_, Option<i64>>(1)?)),
    )
    .db()
}

/// Health of every checked channel: `(state, checked_at)` per channel id.
pub fn channel_health(c: &Connection) -> Result<HashMap<Id, (String, i64)>> {
    let mut st = c
        .prepare_cached(
            "SELECT channel_id, state, checked_at FROM live_channel_health \
             WHERE channel_id NOT IN (SELECT channel_id FROM live_channel_gone)",
        )
        .db()?;
    st.query_map([], |r| Ok((get_id(r, 0)?, (r.get(1)?, r.get(2)?))))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// Sets (`Some("dead" | "geo")`) or clears (`None`) what is known about a channel's stream.
pub fn set_channel_health(tx: &mut Tx<'_>, id: Id, state: Option<&str>, now: i64) -> Result<()> {
    match state {
        Some(s) => {
            if s != "dead" && s != "geo" {
                return Err(EngineError::invalid("state", "dead or geo"));
            }
            tx.conn()
                .execute(
                    "INSERT INTO live_channel_health(channel_id, state, checked_at) \
                     SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM live_channel WHERE id = ?1) \
                     ON CONFLICT(channel_id) DO UPDATE SET state = excluded.state, checked_at = excluded.checked_at",
                    params![idb(&id), s, now],
                )
                .db()?;
        }
        None => {
            tx.conn()
                .execute(
                    "DELETE FROM live_channel_health WHERE channel_id = ?1",
                    [idb(&id)],
                )
                .db()?;
        }
    }
    Ok(())
}
