//! Who asked for which title to be deleted. Static SQL, bound values only.

use engine_domain::delete_asks::{DeleteAsk, DeleteAskState, DeleteAsker, DeleteDecision};
use engine_domain::{EngineError, Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT a.id, a.item_id, a.media_kind, a.tmdb_id, a.title, a.year, a.state, a.answer, a.decided_by, \
             a.created_at, a.updated_at, a.artist FROM delete_ask a ",
            $rest
        )
    };
}

fn odd(e: impl ToString) -> EngineError {
    EngineError::Db(e.to_string())
}

fn numbers(l: &[u32]) -> Result<String> {
    serde_json::to_string(l).map_err(odd)
}

fn ids(l: &[Id]) -> Result<String> {
    let l: Vec<String> = l.iter().map(Id::to_string).collect();
    serde_json::to_string(&l).map_err(odd)
}

fn people(c: &Connection, ask: Id) -> Result<Vec<DeleteAsker>> {
    let mut st = c
        .prepare_cached(
            "SELECT user_id, seasons, reason, at, item_id FROM delete_ask_person WHERE ask_id = ?1 ORDER BY at, user_id",
        )
        .db()?;
    st.query_map([idb(&ask)], |r| {
        let seasons: String = r.get(1)?;
        Ok(DeleteAsker {
            user_id: get_id(r, 0)?,
            item_id: get_id(r, 4)?,
            seasons: serde_json::from_str(&seasons).unwrap_or_default(),
            reason: r.get(2)?,
            at: r.get(3)?,
        })
    })
    .db()?
    .map(|r| r.db())
    .collect()
}

fn collect(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<DeleteAsk>> {
    let rows: Vec<(DeleteAsk, String, String)> = {
        let mut st = c.prepare_cached(sql).db()?;
        let rows = st
            .query_map(p, |r| {
                let one = DeleteAsk {
                    id: get_id(r, 0)?,
                    item_id: get_id(r, 1)?,
                    kind: engine_domain::delete_asks::DeleteKind::Movie,
                    artist: r.get(11)?,
                    tmdb_id: r.get(3)?,
                    title: r.get(4)?,
                    year: r.get(5)?,
                    state: DeleteAskState::Open,
                    answer: r.get(7)?,
                    decided_by: get_opt_id(r, 8)?,
                    created_at: r.get(9)?,
                    updated_at: r.get(10)?,
                    people: Vec::new(),
                };
                Ok((one, r.get(2)?, r.get(6)?))
            })
            .db()?;
        rows.map(|r| r.db()).collect::<Result<_>>()?
    };
    let mut out = Vec::with_capacity(rows.len());
    for (mut one, kind, state) in rows {
        one.kind = kind.parse().map_err(odd)?;
        one.state =
            DeleteAskState::parse(&state).ok_or_else(|| odd(format!("unknown state {state:?}")))?;
        one.people = people(c, one.id)?;
        out.push(one);
    }
    Ok(out)
}

pub fn get(c: &Connection, id: Id) -> Result<DeleteAsk> {
    collect(c, select!("WHERE a.id = ?1"), [idb(&id)])?
        .pop()
        .ok_or(EngineError::NotFound)
}

pub fn list(
    c: &Connection,
    state: Option<DeleteAskState>,
    user: Option<Id>,
) -> Result<Vec<DeleteAsk>> {
    collect(
        c,
        select!(
            "WHERE (?1 IS NULL OR a.state = ?1) AND (?2 IS NULL OR EXISTS \
             (SELECT 1 FROM delete_ask_person p WHERE p.ask_id = a.id AND p.user_id = ?2)) \
             ORDER BY a.created_at DESC, a.id"
        ),
        params![
            state.map(DeleteAskState::as_str),
            user.as_ref().map(|u| idb(u).to_vec())
        ],
    )
}

pub fn of_title(c: &Connection, items: &[Id], user: Id) -> Result<Option<DeleteAsk>> {
    Ok(collect(
        c,
        select!(
            "JOIN delete_ask_person p ON p.ask_id = a.id AND p.user_id = ?2 \
             WHERE a.item_id IN (SELECT unhex(value) FROM json_each(?1)) \
             ORDER BY a.state = 'open' DESC, a.updated_at DESC LIMIT 1"
        ),
        params![ids(items)?, idb(&user)],
    )?
    .pop())
}

pub fn open_of(c: &Connection, items: &[Id]) -> Result<Option<DeleteAsk>> {
    Ok(collect(
        c,
        select!(
            "WHERE a.state = 'open' AND a.item_id IN \
             (SELECT unhex(value) FROM json_each(?1)) ORDER BY a.created_at LIMIT 1"
        ),
        [ids(items)?],
    )?
    .pop())
}

pub fn ask(tx: &mut Tx<'_>, new: &DeleteAsk, same: &[Id]) -> Result<(DeleteAsk, bool)> {
    let person = new.people.first().ok_or_else(|| odd("nobody asks"))?;
    let c = tx.conn();
    let there = open_of(c, same)?;
    let fresh = there.is_none();
    let id = match there {
        Some(a) => {
            c.execute(
                "UPDATE delete_ask SET updated_at = ?2 WHERE id = ?1",
                params![idb(&a.id), new.updated_at],
            )
            .db()?;
            a.id
        }
        None => {
            c.execute(
                "INSERT INTO delete_ask(id, item_id, media_kind, tmdb_id, title, year, state, created_at, updated_at, artist) \
                 VALUES (?1,?2,?3,?4,?5,?6,'open',?7,?8,?9)",
                params![
                    idb(&new.id),
                    idb(&new.item_id),
                    new.kind.as_str(),
                    new.tmdb_id,
                    new.title,
                    new.year,
                    new.created_at,
                    new.updated_at,
                    new.artist
                ],
            )
            .db()?;
            new.id
        }
    };
    c.execute(
        "INSERT INTO delete_ask_person(ask_id, user_id, seasons, reason, at, item_id) VALUES (?1,?2,?3,?4,?5,?6) \
         ON CONFLICT(ask_id, user_id) DO UPDATE SET seasons = excluded.seasons, reason = excluded.reason, \
         item_id = excluded.item_id",
        params![
            idb(&id),
            idb(&person.user_id),
            numbers(&person.seasons)?,
            person.reason,
            person.at,
            idb(&person.item_id)
        ],
    )
    .db()?;
    Ok((get(c, id)?, fresh))
}

pub fn decide(tx: &mut Tx<'_>, id: Id, d: &DeleteDecision) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE delete_ask SET state = ?2, answer = ?3, decided_by = ?4, updated_at = ?5 \
             WHERE id = ?1 AND state = 'open'",
            params![idb(&id), d.state.as_str(), d.answer, idb(&d.by), d.at],
        )
        .db()?;
    Ok(n > 0)
}

pub fn withdraw(tx: &mut Tx<'_>, id: Id, user: Id, at: i64) -> Result<bool> {
    let a = match get(tx.conn(), id) {
        Err(EngineError::NotFound) => return Ok(false),
        a => a?,
    };
    if a.state != DeleteAskState::Open || a.asked_by(user).is_none() {
        return Ok(false);
    }
    // The last one stays in the entry, so that it still says whose it was.
    let sql = if a.people.len() > 1 {
        tx.conn()
            .execute(
                "DELETE FROM delete_ask_person WHERE ask_id = ?1 AND user_id = ?2",
                params![idb(&id), idb(&user)],
            )
            .db()?;
        "UPDATE delete_ask SET updated_at = ?2 WHERE id = ?1"
    } else {
        "UPDATE delete_ask SET state = 'withdrawn', updated_at = ?2 WHERE id = ?1"
    };
    tx.conn().execute(sql, params![idb(&id), at]).db()?;
    Ok(true)
}
