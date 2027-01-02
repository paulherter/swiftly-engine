//! `ItemQuery` to SQL. The ONLY place with dynamic SQL (SECURITY.md 2.14, SEC-55): the text is
//! built from `&'static str` fragments, every user value is a bound parameter, sort columns come
//! from an enum-to-literal map, FTS input goes through `fts_phrase`.

use engine_domain::search_text::{PersonName, TitleRow, TitleScope};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, Result, SortField, SortOrder};
use rusqlite::Connection;
use rusqlite::params_from_iter;
use rusqlite::types::Value;

use crate::sql::{DbResult, get_id, idb};

/// Searches shorter than this are a prefix of `sort_title`; from here on a substring match.
pub const FTS_MIN_CHARS: usize = 3;
const FTS_MAX_CHARS: usize = 200;
/// Most values in one list filter. Of the server's own `ids` there may be more
/// ([`ItemQuery::own_ids`]).
pub const MAX_LIST: usize = 500;
/// Largest `start` offset.
pub const MAX_START: u32 = 10_000_000;

/// SQL text and its bound values, in order.
struct Built {
    sql: String,
    params: Vec<Value>,
}

impl Built {
    fn new() -> Self {
        Built {
            sql: String::new(),
            params: Vec::new(),
        }
    }
    fn push(&mut self, fragment: &'static str) {
        self.sql.push_str(fragment);
    }
    fn bind(&mut self, v: impl Into<Value>) {
        self.params.push(v.into());
    }
    /// Another query inside this one, one fixed text in it exchanged for another fixed text.
    fn append(&mut self, other: Built, from: &'static str, to: &'static str) {
        self.sql.push_str(&other.sql.replacen(from, to, 1));
        self.params.extend(other.params);
    }
    /// `(?,?,?)` for `n` values.
    fn placeholders(&mut self, n: usize) {
        self.push("(");
        for i in 0..n {
            self.push(if i == 0 { "?" } else { ",?" });
        }
        self.push(")");
    }
}

/// The rating of `i` or, when it has none, of its parent or grandparent (Jellyfin's inherited
/// rating; same rule as `engine_domain::inherited_rating`).
macro_rules! inherited_rating_sql {
    () => {
        "COALESCE(NULLIF(i.official_rating, ''), \
         (SELECT NULLIF(p.official_rating, '') FROM item p WHERE p.id = i.parent_id), \
         (SELECT NULLIF(g.official_rating, '') FROM item g WHERE g.id = \
            (SELECT p2.parent_id FROM item p2 WHERE p2.id = i.parent_id)))"
    };
}

/// `BlockUnratedItems`: items of these kinds need a readable rating (same mapping as
/// `Policy::can_see`).
fn push_block_unrated(b: &mut Built, kinds: &[engine_domain::ItemKind]) {
    if kinds.is_empty() {
        return;
    }
    b.push("AND (i.kind NOT IN ");
    b.placeholders(kinds.len());
    for k in kinds {
        b.bind(k.as_str().to_owned());
    }
    b.push(concat!(
        " OR rating_age(",
        inherited_rating_sql!(),
        ") IS NOT NULL) "
    ));
}

/// Tag rules (`BlockedTags` / `AllowedTags`): the item's own tags and those of its parent and
/// grandparent (season, series) decide.
fn push_tag_rules(b: &mut Built, v: &engine_domain::Visibility) {
    const MATCH: &str = "EXISTS (SELECT 1 FROM item_value tv WHERE tv.kind = 'tag' \
        AND ulower(trim(tv.value)) IN ";
    const OF_ITEM: &str = " AND (tv.item_id = i.id OR tv.item_id = i.parent_id \
        OR tv.item_id = (SELECT tp.parent_id FROM item tp WHERE tp.id = i.parent_id))) ";
    if !v.blocked_tags.is_empty() {
        b.push("AND NOT ");
        b.push(MATCH);
        b.placeholders(v.blocked_tags.len());
        for t in &v.blocked_tags {
            b.bind(t.clone());
        }
        b.push(OF_ITEM);
    }
    if !v.allowed_tags.is_empty() {
        b.push("AND ");
        b.push(MATCH);
        b.placeholders(v.allowed_tags.len());
        for t in &v.allowed_tags {
            b.bind(t.clone());
        }
        // What a plugin says about a title never opens it for somebody.
        b.push(
            " AND NOT EXISTS (SELECT 1 FROM item_value tq WHERE tq.item_id = tv.item_id \
             AND tq.kind = 'plugin_tag' AND ulower(trim(tq.value)) = ulower(trim(tv.value)))",
        );
        b.push(OF_ITEM);
    }
}

/// A title, season or series whose NFO file or rating was not looked up yet: see
/// `engine_domain::NFO_UNREAD`.
fn push_unread(b: &mut Built, v: &engine_domain::Visibility) {
    if !is_limited(v) {
        return;
    }
    const OF_ITEM: &str = "(i.id, i.parent_id, \
        (SELECT up.parent_id FROM item up WHERE up.id = i.parent_id))) ";
    b.push("AND NOT EXISTS (SELECT 1 FROM item_unread h WHERE h.nfo = 1 AND h.item_id IN ");
    b.push(OF_ITEM);
    if v.max_age.is_some() {
        b.push(concat!(
            "AND (",
            inherited_rating_sql!(),
            " IS NOT NULL OR NOT EXISTS (SELECT 1 FROM item_unread h WHERE h.rating = 1 AND h.item_id IN "
        ));
        b.push(OF_ITEM);
        b.push(") ");
    }
}

/// The kinds of what stands above `kinds` when that is known for all of them (album and artist above a
/// song), else nothing.
fn kinds_above(kinds: &[engine_domain::ItemKind]) -> Vec<engine_domain::ItemKind> {
    use engine_domain::ItemKind as K;
    let mut out = Vec::new();
    for k in kinds {
        let above: &[K] = match k {
            K::Track => &[K::Album, K::Artist],
            K::Album => &[K::Artist],
            K::Episode => &[K::Season, K::Series],
            K::Season => &[K::Series],
            _ => return Vec::new(),
        };
        out.extend(above.iter().filter(|a| !kinds.contains(a)));
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn push_kinds(b: &mut Built, kinds: &[engine_domain::ItemKind]) {
    b.placeholders(kinds.len());
    for k in kinds {
        b.bind(k.as_str().to_owned());
    }
}

/// The age, "unrated" and tag rules of a person, for the row `i`. `above`: see [`kinds_above`]. Few
/// albums and seasons have a rating of their own or are unread, so those few are read once, and a
/// song or an episode outside them is decided without a look at what stands above it.
fn push_age_and_tags(
    b: &mut Built,
    v: &engine_domain::Visibility,
    above: &[engine_domain::ItemKind],
) {
    if above.is_empty() {
        push_rating(b, v);
        push_tag_rules(b, v);
        push_unread(b, v);
        return;
    }
    if v.max_age.is_some() || !v.block_unrated.is_empty() {
        // What stands above with its rating, judged once each: thousands of songs or episodes share it.
        let rated = |b: &mut Built, rule: &'static str| {
            b.push(
                "i.parent_id IN (SELECT r.id FROM (SELECT r.id AS id, COALESCE(NULLIF(r.official_rating, ''), \
                 (SELECT NULLIF(g.official_rating, '') FROM item g WHERE g.id = r.parent_id)) AS rating \
                 FROM item r WHERE r.kind IN ",
            );
            push_kinds(b, above);
            b.push(") r WHERE ");
            b.push(rule);
            b.push(") ");
        };
        b.push("AND CASE WHEN i.official_rating <> '' THEN (1 = 1 ");
        push_rating(b, v);
        b.push(") WHEN ");
        rated(b, "r.rating IS NOT NULL");
        b.push("THEN (1 = 1 ");
        if let Some(max) = v.max_age {
            b.push("AND ");
            rated(b, "COALESCE(rating_age(r.rating) <= ?, ?)");
            b.bind(i64::from(max));
            b.bind(i64::from(v.unrated_by_list));
        }
        if !v.block_unrated.is_empty() {
            b.push("AND (i.kind NOT IN ");
            push_kinds(b, &v.block_unrated);
            b.push(" OR ");
            rated(b, "rating_age(r.rating) IS NOT NULL");
            b.push(") ");
        }
        b.push(") ELSE ");
        if v.max_age.is_some() && !v.unrated_by_list {
            b.push("0 END ");
        } else if v.block_unrated.is_empty() {
            b.push("1 END ");
        } else {
            b.push("i.kind NOT IN ");
            push_kinds(b, &v.block_unrated);
            b.push(" END ");
        }
    }
    push_tag_rules(b, v);
    if is_limited(v) {
        b.push(
            "AND CASE WHEN i.id IN (SELECT item_id FROM item_unread) \
             OR i.parent_id IN (SELECT r.id FROM item r WHERE r.kind IN ",
        );
        push_kinds(b, above);
        b.push(
            " AND (r.id IN (SELECT item_id FROM item_unread) OR r.parent_id IN (SELECT item_id FROM item_unread))) \
             THEN (1 = 1 ",
        );
        push_unread(b, v);
        b.push(") ELSE 1 END ");
    }
}

/// The age and "unrated" rules alone.
fn push_rating(b: &mut Built, v: &engine_domain::Visibility) {
    if let Some(max) = v.max_age {
        b.push(concat!(
            "AND COALESCE(rating_age(",
            inherited_rating_sql!(),
            ") <= ?, ?) "
        ));
        b.bind(i64::from(max));
        b.bind(i64::from(v.unrated_by_list));
    }
    push_block_unrated(b, &v.block_unrated);
}

/// The played mark of `i` itself: one on a series, season, album or artist does not count
/// (`ItemKind::played_by_children`).
macro_rules! own_played {
    () => {
        "(COALESCE(u.played, 0) = 1 AND i.kind NOT IN ('series', 'season', 'album', 'artist'))"
    };
}

/// Whether the series `i` has an episode this person may see (`open`: one they have not played);
/// missing ones never count, as in [`unplayed_counts`]. Inside, `i` is the episode. `CROSS JOIN`
/// keeps the order series, seasons, episodes: a few index lookups per series.
fn push_has_episode(b: &mut Built, v: &engine_domain::Visibility, user: Id, open: bool) {
    b.push(
        "EXISTS (SELECT 1 FROM (SELECT i.id AS id) s CROSS JOIN item n ON n.parent_id = s.id \
         CROSS JOIN item i ON i.parent_id = n.id ",
    );
    if open {
        b.push("LEFT JOIN user_item_data u ON u.user_id = ? AND u.content_key = i.content_key ");
        b.bind(idb(&user).to_vec());
    }
    b.push("WHERE i.kind = 'episode' AND i.missing_since IS NULL ");
    if open {
        b.push(
            "AND COALESCE(u.played, 0) = 0 \
             AND (NOT EXISTS (SELECT 1 FROM episode e WHERE e.item_id = i.id AND e.number IS NULL) \
             OR NOT EXISTS (SELECT 1 FROM item n2 CROSS JOIN item i2 ON i2.parent_id = n2.id \
             CROSS JOIN episode e2 ON e2.item_id = i2.id WHERE n2.parent_id = s.id AND e2.number IS NOT NULL \
             AND i2.missing_since IS NULL)) ",
        );
    }
    // Few episodes are looked at: each is judged by itself.
    push_age_and_tags(b, v, &[]);
    b.push(") ");
}

/// The rows one person may not see all of by age, missing rating or tag.
fn is_limited(v: &engine_domain::Visibility) -> bool {
    v.max_age.is_some()
        || !v.block_unrated.is_empty()
        || !v.blocked_tags.is_empty()
        || !v.allowed_tags.is_empty()
}

/// When the newest episode of the series `i` came that this person may see. An episode is judged by
/// the rating and the tags of its series unless it or its season has some of its own: only such a
/// series is walked, every other one has the date in its row.
fn push_newest_episode_seen(b: &mut Built, v: &engine_domain::Visibility) {
    b.push("CASE WHEN ");
    if v.block_unrated.contains(&ItemKind::Episode) {
        b.push("1 ");
    } else {
        b.push(
            "i.id IN (SELECT n.parent_id FROM item n WHERE n.kind = 'season' AND n.official_rating <> '' \
             UNION SELECT n.parent_id FROM item e JOIN item n ON n.id = e.parent_id \
             WHERE e.kind = 'episode' AND e.official_rating <> '' \
             UNION SELECT n.parent_id FROM item_value t JOIN item n ON n.id = t.item_id \
             WHERE t.kind = 'tag' AND n.kind = 'season' \
             UNION SELECT n.parent_id FROM item_unread t JOIN item n ON n.id = t.item_id \
             WHERE n.kind = 'season' \
             UNION SELECT n.parent_id FROM item_unread t JOIN item e ON e.id = t.item_id \
             JOIN item n ON n.id = e.parent_id WHERE e.kind = 'episode' \
             UNION SELECT n.parent_id FROM item_value t JOIN item e ON e.id = t.item_id \
             JOIN item n ON n.id = e.parent_id WHERE t.kind = 'tag' AND e.kind = 'episode') ",
        );
    }
    b.push(
        "THEN (SELECT MAX(i.added_at) FROM (SELECT i.id AS id) s CROSS JOIN item n ON n.parent_id = s.id \
         CROSS JOIN item i ON i.parent_id = n.id WHERE i.kind = 'episode' AND i.missing_since IS NULL ",
    );
    push_age_and_tags(b, v, &[ItemKind::Season, ItemKind::Series]);
    b.push(") ELSE i.newest_episode_at END");
}

/// Whether this person has started or played an episode of the series `i`. Starts from their own
/// data, so the size of the library does not matter (`+` keeps SQLite off the index by kind).
fn push_touched_episode(b: &mut Built, v: &engine_domain::Visibility, user: Id) {
    b.push(
        "i.id IN (SELECT n.parent_id FROM user_item_data u \
         CROSS JOIN item i ON i.content_key = u.content_key CROSS JOIN item n ON n.id = i.parent_id \
         WHERE u.user_id = ? AND (u.played = 1 OR u.position_ms > 0) \
         AND n.parent_id IS NOT NULL AND +i.kind = 'episode' AND i.missing_since IS NULL ",
    );
    b.bind(idb(&user).to_vec());
    // Few episodes are looked at: each is judged by itself.
    push_age_and_tags(b, v, &[]);
    b.push(") ");
}

/// A search text as an FTS5 phrase restricted to title, original title and the guest a song's
/// artist tag names (migration 0055; the index ignores case and accents): the whole text
/// double-quoted (`"` doubled), at most 200 characters. In a trigram index a phrase is a
/// substring match. Control characters are dropped.
pub fn fts_phrase(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(FTS_MAX_CHARS)
        .collect();
    let mut out = String::from("{title original_title artist} : \"");
    for c in cleaned.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The titles that share a word with a search (`ItemRepo::titles_like`), with what they lie in.
pub fn titles_like(
    conn: &Connection,
    kinds: &[engine_domain::ItemKind],
    scope: &TitleScope,
) -> Result<Vec<TitleRow>> {
    titles_like_at_most(conn, kinds, scope, TitleScope::ALL_MOST)
}

/// [`titles_like`] with at most `most` titles of each kind for [`TitleScope::All`], the newest.
pub fn titles_like_at_most(
    conn: &Connection,
    kinds: &[engine_domain::ItemKind],
    scope: &TitleScope,
    most: usize,
) -> Result<Vec<TitleRow>> {
    let mut out = Vec::new();
    if let TitleScope::Words(words) = scope {
        let mut b = Built::new();
        b.push(TITLE_COLUMNS);
        b.push(
            // Only a song has guests, and the text of a title is long.
            "CASE WHEN i.kind = 'track' THEN NULLIF(item_fts.artist, '') END \
             FROM item_fts CROSS JOIN item i ON i.rowid = item_fts.rowid ",
        );
        b.push(TITLE_ABOVE);
        b.push(" AND i.kind IN ");
        b.placeholders(kinds.len());
        for k in kinds {
            b.bind(k.as_str().to_owned());
        }
        b.push(" AND item_fts MATCH ?");
        let any: Vec<String> = words.iter().map(|w| fts_phrase(w)).collect();
        b.bind(any.join(" OR "));
        read_titles(conn, &b, kinds, &mut out)?;
        return Ok(out);
    }
    // The index has nothing to say here, and its text is many times that of the titles: only the
    // guest of a song is looked up in it, for the songs that are read. Kind by kind, so that each
    // is read along its index and the songs do not use up the room of the albums.
    for kind in kinds {
        let mut b = Built::new();
        b.push(TITLE_COLUMNS);
        b.push(if *kind == engine_domain::ItemKind::Track {
            "(SELECT NULLIF(f.artist, '') FROM item_fts f WHERE f.rowid = i.rowid) FROM item i "
        } else {
            "NULL FROM item i "
        });
        b.push(TITLE_ABOVE);
        b.push(" AND i.kind = ?");
        b.bind(kind.as_str().to_owned());
        if let TitleScope::Start(start) = scope {
            let n = i64::try_from(start.chars().count()).unwrap_or(0);
            b.push(
                " AND (substr(name_fold(i.sort_title), 1, ?) = ? \
                 OR substr(name_fold(i.title), 1, ?) = ?)",
            );
            b.bind(n);
            b.bind(start.clone());
            b.bind(n);
            b.bind(start.clone());
        } else {
            b.push(" ORDER BY i.added_at DESC LIMIT ?");
            b.bind(i64::try_from(most).unwrap_or(i64::MAX));
        }
        read_titles(conn, &b, std::slice::from_ref(kind), &mut out)?;
    }
    Ok(out)
}

/// What [`read_titles`] reads; the artist tag follows as the last column.
const TITLE_COLUMNS: &str = "SELECT i.id, i.kind, i.title, i.original_title, i.sort_title, \
     i.year, p.title, g.title, ";
const TITLE_ABOVE: &str = "LEFT JOIN item p ON p.id = i.parent_id \
     LEFT JOIN item g ON g.id = p.parent_id WHERE i.missing_since IS NULL";

fn read_titles(
    conn: &Connection,
    b: &Built,
    kinds: &[engine_domain::ItemKind],
    out: &mut Vec<TitleRow>,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(&b.sql).db()?;
    let mut rows = stmt.query(params_from_iter(b.params.iter())).db()?;
    while let Some(r) = rows.next().db()? {
        let kind: String = r.get(1).db()?;
        let Some(kind) = kinds.iter().find(|k| k.as_str() == kind) else {
            continue;
        };
        let above: [Option<String>; 2] = [r.get(6).db()?, r.get(7).db()?];
        out.push(TitleRow {
            id: get_id(r, 0).db()?,
            kind: *kind,
            title: r.get(2).db()?,
            original_title: r.get(3).db()?,
            sort_title: r.get(4).db()?,
            year: r.get(5).db()?,
            artist: r.get(8).db()?,
            above: above.into_iter().flatten().collect(),
        });
    }
    Ok(())
}

/// The people a search may mean (`MetaRepo::names_like`).
pub fn names_like(conn: &Connection, scope: &TitleScope) -> Result<Vec<PersonName>> {
    let mut b = Built::new();
    b.push(
        "SELECT p.id, p.name, p.tmdb_id FROM person p \
         WHERE EXISTS (SELECT 1 FROM item_person ip WHERE ip.person_id = p.id)",
    );
    match scope {
        TitleScope::Words(words) => {
            b.push(" AND (0");
            for w in words {
                b.push(" OR instr(name_fold(p.name), ?) > 0");
                b.bind(w.clone());
            }
            b.push(")");
        }
        TitleScope::Start(start) => {
            b.push(" AND instr(' ' || name_fold(p.name), ?) > 0");
            b.bind(format!(" {start}"));
        }
        TitleScope::All => {}
    }
    let mut stmt = conn.prepare_cached(&b.sql).db()?;
    stmt.query_map(params_from_iter(b.params.iter()), |r| {
        Ok(PersonName {
            id: get_id(r, 0)?,
            name: r.get(1)?,
            tmdb_id: r.get(2)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

fn resolve_ids(conn: &Connection, ids: &[Id]) -> Result<Vec<Id>> {
    let mut out = Vec::new();
    for id in ids {
        if let Some(real) = crate::repo::item::resolve(conn, *id)? {
            out.push(real);
        }
    }
    Ok(out)
}

/// Opens "a file of the title has a track that ...", up to what is asked of the track `ms`.
fn push_track(b: &mut Built, by_episodes: bool) {
    b.push(
        "AND EXISTS (SELECT 1 FROM file sf JOIN media_stream ms ON ms.file_id = sf.id \
         WHERE sf.item_id IN (SELECT i.id ",
    );
    // A series asked for by its kind has no file of its own: one episode is enough. One list of ids, not an OR:
    // that read all episodes again for every file.
    if by_episodes {
        b.push(
            "UNION ALL SELECT re.id FROM item re WHERE i.kind = 'series' AND re.kind = 'episode' AND \
             (re.parent_id = i.id OR re.parent_id IN (SELECT rs.id FROM item rs WHERE rs.parent_id = i.id)) ",
        );
    }
    b.push(") AND sf.missing_since IS NULL ");
}

/// The finer filters of `/Items` ([`engine_domain::ItemFilter`]).
/// `by_episodes`: the list asks for series, so a series goes by the files of its episodes.
fn push_filter(b: &mut Built, f: &engine_domain::ItemFilter, by_episodes: bool) {
    if !f.exclude_kinds.is_empty() {
        b.push("AND i.kind NOT IN ");
        b.placeholders(f.exclude_kinds.len());
        for k in &f.exclude_kinds {
            b.bind(k.as_str().to_owned());
        }
        b.push(" ");
    }
    if !f.exclude_ids.is_empty() {
        b.push("AND i.id NOT IN ");
        b.placeholders(f.exclude_ids.len());
        for id in &f.exclude_ids {
            b.bind(idb(id).to_vec());
        }
        b.push(" ");
    }
    if !f.provider_ids.is_empty() {
        b.push("AND i.id IN (SELECT p.item_id FROM provider_ref p WHERE 0");
        for (provider, number) in &f.provider_ids {
            b.push(" OR (p.provider = ? AND p.external_id = ?)");
            b.bind(provider.as_str().to_owned());
            b.bind(number.clone());
        }
        b.push(") ");
    }
    if let Some(ids) = &f.among {
        // One value however many ids: SQLite takes only so many placeholders.
        b.push("AND i.id IN (SELECT unhex(value) FROM json_each(?)) ");
        let hex: Vec<String> = ids.iter().map(|id| format!("\"{}\"", id)).collect();
        b.bind(format!("[{}]", hex.join(",")));
    }
    for group in &f.below {
        b.push(
            "AND i.id IN (WITH RECURSIVE e(id, depth) AS (SELECT id, 1 FROM item WHERE parent_id IN ",
        );
        b.placeholders(group.len());
        for id in group {
            b.bind(idb(id).to_vec());
        }
        b.push(
            " UNION ALL SELECT c.id, e.depth + 1 FROM item c JOIN e ON c.parent_id = e.id WHERE e.depth < 64) \
             SELECT id FROM e) ",
        );
    }
    if let Some(n) = &f.name_starts_with {
        let n = engine_domain::fold_name(n);
        b.push("AND substr(name_fold(i.sort_title), 1, ?) = ? ");
        b.bind(i64::try_from(n.chars().count()).unwrap_or(0));
        b.bind(n);
    }
    if let Some(n) = &f.name_from {
        b.push("AND name_fold(i.sort_title) >= ? ");
        b.bind(engine_domain::fold_name(n));
    }
    if let Some(n) = &f.name_before {
        b.push("AND name_fold(i.sort_title) < ? ");
        b.bind(engine_domain::fold_name(n));
    }
    if let Some(n) = f.parent_number {
        b.push(
            "AND CASE i.kind \
             WHEN 'episode' THEN (SELECT e.season_number FROM episode e WHERE e.item_id = i.id) \
             WHEN 'track' THEN (SELECT t.disc FROM track t WHERE t.item_id = i.id) END = ? ",
        );
        b.bind(i64::from(n));
    }
    if let Some(n) = f.number {
        b.push(
            "AND CASE i.kind \
             WHEN 'episode' THEN (SELECT e.number FROM episode e WHERE e.item_id = i.id) \
             WHEN 'season' THEN (SELECT n.number FROM season n WHERE n.item_id = i.id) \
             WHEN 'track' THEN (SELECT t.number FROM track t WHERE t.item_id = i.id) END = ? ",
        );
        b.bind(i64::from(n));
    }
    if !f.tags.is_empty() {
        b.push("AND EXISTS (SELECT 1 FROM item_value v WHERE v.item_id = i.id AND v.kind = 'tag' AND ulower(TRIM(v.value)) IN ");
        b.placeholders(f.tags.len());
        for t in &f.tags {
            b.bind(t.trim().to_lowercase());
        }
        b.push(") ");
    }
    if !f.official_ratings.is_empty() {
        b.push("AND i.official_rating IN ");
        b.placeholders(f.official_ratings.len());
        for r in &f.official_ratings {
            b.bind(r.clone());
        }
        b.push(" ");
    }
    if let Some(v) = f.has_official_rating {
        b.push(if v {
            "AND COALESCE(i.official_rating, '') <> '' "
        } else {
            "AND COALESCE(i.official_rating, '') = '' "
        });
    }
    if let Some(v) = f.min_community_rating {
        b.push("AND i.community_rating >= ? ");
        b.bind(v);
    }
    if let Some(v) = f.min_critic_rating {
        b.push("AND i.critic_rating >= ? ");
        b.bind(v);
    }
    if let Some(v) = f.premiere_from {
        b.push("AND i.premiere_at >= ? ");
        b.bind(v);
    }
    if let Some(v) = f.premiere_to {
        b.push("AND i.premiere_at <= ? ");
        b.bind(v);
    }
    if let Some(v) = f.has_subtitles {
        b.push(if v { "AND " } else { "AND NOT " });
        b.push(
            "EXISTS (SELECT 1 FROM file sf JOIN media_stream ms ON ms.file_id = sf.id \
             WHERE sf.item_id = i.id AND sf.missing_since IS NULL AND ms.kind = 'subtitle') ",
        );
    }
    if !f.audio.is_empty() {
        push_track(b, by_episodes);
        b.push("AND ms.kind = 'audio' AND LOWER(ms.language) IN (");
        for (i, code) in f.audio.iter().enumerate() {
            b.push(if i == 0 { "?" } else { ", ?" });
            b.bind(code.clone());
        }
        b.push(")) ");
    }
    if !f.resolutions.is_empty() {
        push_track(b, by_episodes);
        b.push("AND ms.kind = 'video' AND (0");
        for r in &f.resolutions {
            // The limits of `Resolution::of`.
            b.push(match r {
                engine_domain::Resolution::Sd => {
                    " OR (ms.width > 0 AND ms.width < 1200 AND ms.height < 2100)"
                }
                engine_domain::Resolution::Hd => {
                    " OR (ms.width >= 1200 AND ms.width < 3800 AND ms.height < 2100)"
                }
                engine_domain::Resolution::Uhd => " OR ms.width >= 3800 OR ms.height >= 2100",
            });
        }
        b.push(")) ");
    }
    if let Some(v) = f.is_liked {
        b.push("AND (COALESCE(u.is_favorite, 0) = 1 OR COALESCE(u.rating >= ?, 0)) = ? ");
        b.bind(engine_domain::LIKED_RATING);
        b.bind(i64::from(v));
    }
    if !f.series_status.is_empty() {
        b.push(if f.among.is_some() {
            "AND +i.kind = 'series' "
        } else {
            "AND i.kind = 'series' "
        });
        b.push("AND EXISTS (SELECT 1 FROM item_value sv WHERE sv.item_id = i.id AND sv.kind = 'status' AND sv.value IN ");
        b.placeholders(f.series_status.len());
        for s in &f.series_status {
            b.bind(s.as_str().to_owned());
        }
        b.push(") ");
    }
}

/// `roots` non-empty: the grouped form for `unplayed_counts` (descendants of every root, one row
/// per root with the total and the played count); `q.parent` is not used then.
fn build(q: &ItemQuery, ids: &[Id], count_only: bool, roots: &[Id]) -> Result<Built> {
    let needs_user = q.is_played.is_some()
        || q.is_favorite.is_some()
        || q.is_resumable.is_some()
        || q.filter.is_liked.is_some();
    if needs_user && q.user.is_none() {
        return Err(EngineError::invalid(
            "user",
            "played/favorite/resumable filters need a user",
        ));
    }
    for (name, n) in [
        ("kinds", q.kinds.len()),
        ("years", q.years.len()),
        ("genres", q.genres.len()),
        ("studios", q.studios.len()),
        ("person_ids", q.person_ids.len()),
        ("exclude_ids", q.filter.exclude_ids.len()),
        ("below", q.filter.below.iter().map(Vec::len).sum()),
        ("tags", q.filter.tags.len()),
        ("official_ratings", q.filter.official_ratings.len()),
        (
            "visibility",
            q.visibility.libraries.as_ref().map_or(0, Vec::len),
        ),
        ("hidden_libraries", q.visibility.hidden_libraries.len()),
    ] {
        if n > MAX_LIST {
            return Err(EngineError::invalid(
                name,
                format!("at most {MAX_LIST} values"),
            ));
        }
    }
    if q.ids.len() > q.ids_allowed() {
        return Err(EngineError::invalid(
            "ids",
            format!("at most {} values", q.ids_allowed()),
        ));
    }
    if q.start > MAX_START {
        return Err(EngineError::invalid("start", "too far into the list"));
    }
    // A plain count says the same without the person's data.
    let join_user = q.user.is_some() && (needs_user || !count_only || !roots.is_empty());
    let mut b = Built::new();
    if !roots.is_empty() {
        // `at` finds the row again without the index of the ids, and `CROSS JOIN` keeps the order (roots, then what
        // lies below them): a page of 100 series in 32 instead of 64 ms, of 100 000 episodes in all.
        b.push("WITH RECURSIVE d(root, id, at, depth) AS (SELECT parent_id, id, rowid, 1 FROM item WHERE parent_id IN ");
        b.placeholders(roots.len());
        for r in roots {
            b.bind(idb(r).to_vec());
        }
        b.push(
            " UNION ALL SELECT d.root, item.id, item.rowid, d.depth + 1 FROM d CROSS JOIN item ON item.parent_id = d.id \
             WHERE d.depth < 64) ",
        );
    } else if let (Some(parent), true) = (q.parent, q.recursive) {
        b.push(
            "WITH RECURSIVE d(id, depth) AS (SELECT id, 1 FROM item WHERE parent_id = ? \
             UNION ALL SELECT item.id, d.depth + 1 FROM item JOIN d ON item.parent_id = d.id WHERE d.depth < 64) ",
        );
        b.bind(idb(&parent).to_vec());
    }
    b.push(if !roots.is_empty() {
        "SELECT d.root, COUNT(*), COALESCE(SUM(COALESCE(u.played, 0) = 1), 0), \
         COALESCE(SUM((SELECT e.number IS NULL FROM episode e WHERE e.item_id = i.id) = 1), 0), \
         COALESCE(SUM(COALESCE(u.played, 0) = 1 AND (SELECT e.number IS NULL FROM episode e WHERE e.item_id = i.id) = 1), 0) \
         FROM d CROSS JOIN item i ON i.rowid = d.at "
    } else if count_only {
        "SELECT COUNT(*) FROM item i "
    } else {
        "SELECT i.id FROM item i "
    });
    if let (true, Some(user)) = (join_user, q.user) {
        b.push("LEFT JOIN user_item_data u ON u.user_id = ? AND u.content_key = i.content_key ");
        b.bind(idb(&user).to_vec());
    }
    b.push("WHERE 1 = 1 ");
    // `+` keeps SQLite off the indexes by kind and by library. Without statistics (a server just read in) it takes them
    // before a list of known titles and reads every film.
    let by_id = q.filter.among.is_some();
    if let Some(lib) = q.library {
        b.push(if by_id {
            "AND +i.library_id = ? "
        } else {
            "AND i.library_id = ? "
        });
        b.bind(idb(&lib).to_vec());
    }
    match (q.parent, q.recursive) {
        _ if !roots.is_empty() => {}
        (Some(_), true) => b.push("AND i.id IN (SELECT id FROM d) "),
        (Some(parent), false) => {
            b.push("AND i.parent_id = ? ");
            b.bind(idb(&parent).to_vec());
        }
        // A library browsed level by level (photo albums): its top level is what has no parent.
        (None, false)
            if q.library.is_some()
                && q.kinds.iter().any(|k| {
                    matches!(
                        k,
                        engine_domain::ItemKind::Photo
                            | engine_domain::ItemKind::PhotoAlbum
                            | engine_domain::ItemKind::Folder
                    )
                }) =>
        {
            // Photo libraries only: a movie inside a collection stays visible elsewhere.
            b.push(
                "AND (i.parent_id IS NULL OR NOT EXISTS \
                 (SELECT 1 FROM library pl WHERE pl.id = i.library_id AND pl.kind = 'photos')) ",
            );
        }
        (None, _) => {}
    }
    if let Some(libs) = &q.visibility.libraries {
        b.push(if by_id {
            "AND +i.library_id IN "
        } else {
            "AND i.library_id IN "
        });
        b.placeholders(libs.len());
        for l in libs {
            b.bind(idb(l).to_vec());
        }
    }
    push_hidden_libraries(&mut b, &q.visibility.hidden_libraries);
    if q.hide_missing {
        b.push("AND i.missing_since IS NULL ");
    }
    // An artist whose last album was filed under another artist by a hand edit has nothing to
    // show: it stays out of every list (its row stays, so a rescan finds it again).
    b.push(
        "AND (i.kind <> 'artist' OR EXISTS (SELECT 1 FROM item ch WHERE ch.parent_id = i.id AND ch.kind <> 'extra')) ",
    );
    // For a few known titles the plain rule is quicker than looking up what carries a rating.
    let many = roots.is_empty() || roots.len() >= 16;
    let above = if ids.is_empty() && many && q.parent.is_none() {
        kinds_above(&q.kinds)
    } else {
        Vec::new()
    };
    push_age_and_tags(&mut b, &q.visibility, &above);
    if q.kinds.is_empty() {
        // Extras (trailers, featurettes) belong to their movie or series: only a query that names
        // the kind sees them.
        b.push("AND i.kind <> 'extra' ");
    } else {
        b.push(if by_id {
            "AND +i.kind IN "
        } else {
            "AND i.kind IN "
        });
        b.placeholders(q.kinds.len());
        for k in &q.kinds {
            b.bind(k.as_str().to_owned());
        }
    }
    push_filter(
        &mut b,
        &q.filter,
        q.kinds.contains(&engine_domain::ItemKind::Series),
    );
    if !q.ids.is_empty() {
        b.push("AND i.id IN ");
        if ids.len() > MAX_LIST {
            // Many of them go in as one value: one statement, however many there are.
            b.push("(SELECT unhex(value) FROM json_each(?)) ");
            let hex: Vec<String> = ids.iter().map(ToString::to_string).collect();
            b.bind(format!("[\"{}\"]", hex.join("\",\"")));
        } else {
            b.placeholders(ids.len());
            for id in ids {
                b.bind(idb(id).to_vec());
            }
        }
    }
    if !q.years.is_empty() {
        let years = |b: &mut Built| {
            b.placeholders(q.years.len());
            for y in &q.years {
                b.bind(i64::from(*y));
            }
        };
        // A track is of the year of its album (same rule as `Core::enrich`).
        b.push("AND (i.year IN ");
        years(&mut b);
        b.push(
            " OR (i.kind = 'track' AND i.year IS NULL \
             AND EXISTS (SELECT 1 FROM item al WHERE al.id = i.parent_id AND al.year IN ",
        );
        years(&mut b);
        b.push("))) ");
    }
    if let Some(text) = &q.search {
        let folded = engine_domain::fold_name(text);
        let chars = folded.chars().count();
        if chars < FTS_MIN_CHARS {
            b.push("AND substr(name_fold(i.sort_title), 1, ?) = ? ");
            b.bind(i64::try_from(chars).unwrap_or(0));
            b.bind(folded);
        } else {
            b.push("AND i.rowid IN (SELECT rowid FROM item_fts WHERE item_fts MATCH ?) ");
            b.bind(fts_phrase(text));
        }
    }
    if !q.genres.is_empty() {
        // Effective genres: a track without its own takes its album's, else the artist's; an
        // album without its own takes its tracks' (same rule as `Core::enrich`). Every branch is
        // keyed by one item id, so a movie or series filter stays a primary-key lookup.
        let names = |b: &mut Built| {
            b.push(" AND v.kind = 'genre' AND v.value COLLATE NOCASE IN ");
            b.placeholders(q.genres.len());
            for g in &q.genres {
                b.bind(g.clone());
            }
            b.push(")");
        };
        b.push("AND (EXISTS (SELECT 1 FROM item_value v WHERE v.item_id = i.id");
        names(&mut b);
        b.push(
            " OR (i.kind = 'track' \
             AND NOT EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = i.id AND o.kind = 'genre') \
             AND (EXISTS (SELECT 1 FROM item_value v WHERE v.item_id = i.parent_id",
        );
        names(&mut b);
        b.push(
            " OR (NOT EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = i.parent_id AND o.kind = 'genre') \
             AND EXISTS (SELECT 1 FROM item_value v \
             WHERE v.item_id = (SELECT p.parent_id FROM item p WHERE p.id = i.parent_id)",
        );
        names(&mut b);
        b.push(
            "))) OR (i.kind = 'album' \
             AND NOT EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = i.id AND o.kind = 'genre') \
             AND EXISTS (SELECT 1 FROM item c JOIN item_value v ON v.item_id = c.id WHERE c.parent_id = i.id",
        );
        names(&mut b);
        b.push(")) ");
    }
    if !q.studios.is_empty() {
        b.push("AND EXISTS (SELECT 1 FROM item_value v WHERE v.item_id = i.id AND v.kind = 'studio' AND v.value IN ");
        b.placeholders(q.studios.len());
        for g in &q.studios {
            b.bind(g.clone());
        }
        b.push(") ");
    }
    if !q.person_ids.is_empty() {
        b.push(
            "AND EXISTS (SELECT 1 FROM item_person ip WHERE ip.item_id = i.id AND ip.person_id IN ",
        );
        b.placeholders(q.person_ids.len());
        for p in &q.person_ids {
            b.bind(idb(p).to_vec());
        }
        b.push(") ");
    }
    // Played and progress are kept per episode: a series asked for by its kind is what its episodes are.
    let series_user = q
        .user
        .filter(|_| q.kinds.contains(&engine_domain::ItemKind::Series));
    if let Some(v) = q.is_played {
        b.push("AND ");
        if let Some(user) = series_user {
            b.push("CASE WHEN i.kind = 'series' THEN ");
            if v {
                push_has_episode(&mut b, &q.visibility, user, false);
                b.push("AND NOT ");
            }
            push_has_episode(&mut b, &q.visibility, user, true);
            b.push("ELSE ");
        }
        // A video that says watched and was begun again counts as begun.
        b.push(concat!(
            "(",
            own_played!(),
            " AND NOT (i.kind IN ('movie', 'episode', 'video') AND COALESCE(u.position_ms, 0) > 0 \
             AND COALESCE(u.last_played_at, 0) >= ?)) = ? "
        ));
        b.bind(q.filter.watched_again_since.unwrap_or(i64::MAX));
        b.bind(i64::from(v));
        if series_user.is_some() {
            b.push("END ");
        }
    }
    if let Some(v) = q.is_favorite {
        b.push(if v {
            "AND COALESCE(u.is_favorite, 0) = 1 "
        } else {
            "AND COALESCE(u.is_favorite, 0) = 0 "
        });
    }
    if let Some(v) = q.is_resumable {
        b.push("AND ");
        if let Some(user) = series_user {
            b.push("CASE WHEN i.kind = 'series' THEN ");
            push_touched_episode(&mut b, &q.visibility, user);
            b.push("AND ");
            push_has_episode(&mut b, &q.visibility, user, true);
            b.push("ELSE ");
        }
        b.push(
            "COALESCE(u.position_ms > 0 AND (u.played = 0 OR COALESCE(u.last_played_at, 0) >= ?), 0) ",
        );
        b.bind(q.filter.watched_again_since.unwrap_or(i64::MIN));
        if series_user.is_some() {
            b.push("END ");
        }
        b.push("= ? ");
        b.bind(i64::from(v));
    }
    if count_only {
        return Ok(b);
    }
    push_page(&mut b, q, join_user);
    Ok(b)
}

/// Shelves nobody is shown ([`engine_domain::Visibility::hidden_libraries`]).
fn push_hidden_libraries(b: &mut Built, hidden: &[Id]) {
    if hidden.is_empty() {
        return;
    }
    b.push("AND i.library_id NOT IN ");
    b.placeholders(hidden.len());
    for l in hidden {
        b.bind(idb(l).to_vec());
    }
}

/// The query of a listing: [`build`], or the folded form of it.
fn build_listing(q: &ItemQuery, ids: &[Id], count_only: bool) -> Result<Built> {
    if q.filter.fold_collections {
        build_folded(q, ids, count_only)
    } else {
        build(q, ids, count_only, &[])
    }
}

/// [`engine_domain::ItemFilter::fold_collections`]: the titles the query finds, those inside a
/// collection the person sees replaced by the collection; then sorted and paged as one list.
fn build_folded(q: &ItemQuery, ids: &[Id], count_only: bool) -> Result<Built> {
    const COUNT: &str = "SELECT COUNT(*) FROM item i ";
    const IDS: &str = "SELECT i.id AS id FROM item i ";
    let found = build(q, ids, true, &[])?;
    let boxes = build(
        &ItemQuery {
            kinds: vec![engine_domain::ItemKind::Collection],
            visibility: q.visibility.clone(),
            hide_missing: q.hide_missing,
            ..ItemQuery::default()
        },
        &[],
        true,
        &[],
    )?;
    if !found.sql.contains(COUNT) || !boxes.sql.contains(COUNT) {
        return Err(EngineError::Db("folded listing".into()));
    }
    let join_user = q.user.is_some() && !count_only;
    let mut b = Built::new();
    b.push(if count_only {
        COUNT
    } else {
        "SELECT i.id FROM item i "
    });
    if let (true, Some(user)) = (join_user, q.user) {
        b.push("LEFT JOIN user_item_data u ON u.user_id = ? AND u.content_key = i.content_key ");
        b.bind(idb(&user).to_vec());
    }
    b.push("WHERE i.id IN (WITH found AS MATERIALIZED (");
    b.append(found, COUNT, IDS);
    b.push("), boxes AS MATERIALIZED (");
    b.append(boxes, COUNT, IDS);
    b.push(
        "), inside AS MATERIALIZED (SELECT ci.item_id AS item, ci.collection_id AS box FROM collection_item ci \
         JOIN collection bc ON bc.item_id = ci.collection_id AND bc.source <> 'tmdb' \
         JOIN boxes ON boxes.id = ci.collection_id) \
         SELECT id FROM found WHERE id NOT IN (SELECT item FROM inside) \
         UNION SELECT inside.box FROM inside JOIN found ON found.id = inside.item) ",
    );
    if !count_only {
        push_page(&mut b, q, join_user);
    }
    Ok(b)
}

/// `ORDER BY`, `LIMIT` and `OFFSET` of a listing over `item i` (and `u`, the person's data).
fn push_page(b: &mut Built, q: &ItemQuery, join_user: bool) {
    b.push("ORDER BY ");
    for (field, order) in &q.effective_sort() {
        if let SortField::Shuffle(seed) = field {
            b.bind(seed.cast_signed());
        }
        let column = match field {
            SortField::SortName => "i.sort_title",
            SortField::DateCreated => "i.added_at",
            // Read from the index: nothing in this list has content of its own.
            SortField::DateLastContentAdded
                if !q.kinds.is_empty()
                    && !(q.kinds.iter())
                        .any(|k| matches!(k, ItemKind::Series | ItemKind::Artist)) =>
            {
                "i.added_at"
            }
            SortField::DateLastContentAdded => {
                b.push("CASE i.kind WHEN 'series' THEN COALESCE(");
                if is_limited(&q.visibility) {
                    push_newest_episode_seen(b, &q.visibility);
                } else {
                    b.push("i.newest_episode_at");
                }
                ", i.added_at) \
                 WHEN 'artist' THEN COALESCE((SELECT MAX(t.added_at) FROM item a JOIN item t ON t.parent_id = a.id \
                 WHERE a.parent_id = i.id AND t.missing_since IS NULL), i.added_at) ELSE i.added_at END"
            }
            SortField::PremiereDate => "i.premiere_at",
            SortField::CommunityRating => "i.community_rating",
            // The runtime the item shows: the probed length of its file (all parts of a film in
            // parts, all tracks of an album), else the metadata runtime.
            SortField::Runtime => {
                "COALESCE(\
                 (SELECT SUM(m.duration_ms) FROM file f JOIN media_info m ON m.file_id = f.id \
                  WHERE f.item_id = i.id AND f.missing_since IS NULL AND f.part_no IS NOT NULL AND m.duration_ms > 0), \
                 (SELECT m.duration_ms FROM file f JOIN media_info m ON m.file_id = f.id \
                  WHERE f.item_id = i.id AND f.missing_since IS NULL AND m.duration_ms > 0 ORDER BY f.name LIMIT 1), \
                 (SELECT SUM(m.duration_ms) FROM item t JOIN file f ON f.item_id = t.id JOIN media_info m ON m.file_id = f.id \
                  WHERE i.kind = 'album' AND t.parent_id = i.id AND f.missing_since IS NULL), \
                 i.runtime_ms)"
            }
            SortField::TrackNumber => {
                "COALESCE((SELECT t.disc * 10000 + t.number FROM track t WHERE t.item_id = i.id), \
                 (SELECT COALESCE(e.season_number, 0) * 10000 + COALESCE(e.number, 0) FROM episode e WHERE e.item_id = i.id), \
                 (SELECT COALESCE(n.number, 0) FROM season n WHERE n.item_id = i.id), 0)"
            }
            SortField::PlayCount if join_user => "u.play_count",
            SortField::DatePlayed if join_user => "u.last_played_at",
            SortField::DateSeen if join_user => {
                b.push(
                    "CASE i.kind WHEN 'series' THEN (SELECT MAX(du.last_played_at) FROM item de \
                     JOIN user_item_data du ON du.content_key = de.content_key AND du.user_id = ? \
                     WHERE de.kind = 'episode' AND (de.parent_id = i.id OR de.parent_id IN \
                     (SELECT ds.id FROM item ds WHERE ds.parent_id = i.id))) ELSE u.last_played_at END",
                );
                if let Some(u) = q.user {
                    b.bind(idb(&u).to_vec());
                }
                ""
            }
            SortField::DateFavorited if join_user => "u.favorited_at",
            SortField::Played if join_user => own_played!(),
            SortField::Favorite if join_user => "COALESCE(u.is_favorite, 0)",
            SortField::PlayCount
            | SortField::DatePlayed
            | SortField::DateSeen
            | SortField::DateFavorited
            | SortField::Played
            | SortField::Favorite => "NULL",
            SortField::Year => "i.year",
            SortField::CriticRating => "i.critic_rating",
            SortField::OfficialRating => "rating_age(i.official_rating)",
            SortField::SeriesName => {
                "(SELECT CASE p.kind WHEN 'series' THEN p.sort_title \
                 ELSE (SELECT g.sort_title FROM item g WHERE g.id = p.parent_id) END \
                 FROM item p WHERE p.id = i.parent_id AND i.kind IN ('season', 'episode'))"
            }
            SortField::Album => {
                "(SELECT p.sort_title FROM item p WHERE p.id = i.parent_id AND i.kind = 'track')"
            }
            SortField::Artist => {
                "(SELECT CASE p.kind WHEN 'artist' THEN p.sort_title \
                 ELSE (SELECT g.sort_title FROM item g WHERE g.id = p.parent_id) END \
                 FROM item p WHERE p.id = i.parent_id AND i.kind IN ('album', 'track'))"
            }
            SortField::Studio => {
                "(SELECT MIN(ulower(v.value)) FROM item_value v WHERE v.item_id = i.id AND v.kind = 'studio')"
            }
            // `ItemKind::is_folder`.
            SortField::Folder => {
                "i.kind IN ('series', 'season', 'collection', 'artist', 'album', 'photo_album', 'folder')"
            }
            SortField::Shuffle(_) => "shuffle(i.rowid, ?)",
        };
        b.push(column);
        let may_lack = matches!(
            field,
            SortField::Year
                | SortField::CommunityRating
                | SortField::CriticRating
                | SortField::DateSeen
        );
        b.push(match order {
            // Without a year, a score or a day it was watched a title comes last in both directions.
            SortOrder::Ascending if may_lack => " ASC NULLS LAST, ",
            SortOrder::Ascending => " ASC, ",
            SortOrder::Descending => " DESC, ",
        });
    }
    b.push("i.id ASC LIMIT ? OFFSET ?");
    b.bind(i64::from(q.limit.min(q.most())));
    b.bind(i64::from(q.start));
}

/// What a person has seen, begun or liked is a few rows of their own: the search starts there, not at
/// every title of the library.
fn from_own(q: &ItemQuery, b: &mut Built) {
    const ALL: &str = "FROM item i LEFT JOIN user_item_data u ON u.user_id = ? AND u.content_key = i.content_key \
         WHERE 1 = 1 ";
    const OWN: &str = "FROM user_item_data u CROSS JOIN item i ON i.content_key = u.content_key WHERE u.user_id = ? ";
    // A series is seen through its episodes, and a few known titles are found faster by their ids.
    let wide = q.ids.is_empty()
        && q.parent.is_none()
        && q.filter.among.is_none()
        && q.filter.below.is_empty()
        && !q.kinds.contains(&engine_domain::ItemKind::Series);
    let own = [
        q.is_played,
        q.is_favorite,
        q.is_resumable,
        q.filter.is_liked,
    ]
    .contains(&Some(true));
    if wide && own && b.sql.starts_with("SELECT") {
        b.sql = b.sql.replacen(ALL, OWN, 1);
    }
}

/// A list by name of titles that all lie in one library is a list of that library: there an index has
/// them in this order, and the page is read without sorting everything.
fn only_shelf(conn: &Connection, q: &ItemQuery) -> Result<Option<ItemQuery>> {
    use engine_domain::ItemKind;
    let by_name = matches!(q.effective_sort().first(), Some((SortField::SortName, _)));
    let [kind] = q.kinds[..] else {
        return Ok(None);
    };
    // A library of photos asked for by itself shows its top level only.
    let photos = matches!(
        kind,
        ItemKind::Photo | ItemKind::PhotoAlbum | ItemKind::Folder
    );
    if !by_name || photos || q.library.is_some() || q.parent.is_some() || !q.ids.is_empty() {
        return Ok(None);
    }
    let holders: Vec<Id> = conn
        .prepare_cached(
            "SELECT l.id FROM library l WHERE EXISTS \
             (SELECT 1 FROM item i WHERE i.library_id = l.id AND i.kind = ?1)",
        )
        .db()?
        .query_map([kind.as_str()], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(match holders[..] {
        [one] => Some(ItemQuery {
            library: Some(one),
            ..q.clone()
        }),
        _ => None,
    })
}

/// The ids of one page and the total number of matches.
pub fn run(conn: &Connection, q: &ItemQuery) -> Result<(Vec<Id>, u64)> {
    if q.ids.len() > q.ids_allowed() {
        return Err(EngineError::invalid(
            "ids",
            format!("at most {} values", q.ids_allowed()),
        ));
    }
    let ids = resolve_ids(conn, &q.ids)?;
    if !q.ids.is_empty() && ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let shelf = only_shelf(conn, q)?;
    let q = shelf.as_ref().unwrap_or(q);
    let mut found: Vec<Id> = Vec::new();
    if q.limit > 0 {
        let mut page = build_listing(q, &ids, false)?;
        from_own(q, &mut page);
        let mut stmt = conn.prepare_cached(&page.sql).db()?;
        found = stmt
            .query_map(params_from_iter(page.params.iter()), |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
    }
    if q.skip_total {
        let n = found.len() as u64;
        return Ok((found, n));
    }
    // The list ends on this page: nothing is left to count.
    let most = q.limit.min(q.most());
    let n = u32::try_from(found.len()).unwrap_or(u32::MAX);
    if n < most && (n > 0 || q.start == 0) {
        return Ok((found, u64::from(q.start) + u64::from(n)));
    }
    let mut count = build_listing(q, &ids, true)?;
    from_own(q, &mut count);
    let total: i64 = conn
        .prepare_cached(&count.sql)
        .db()?
        .query_row(params_from_iter(count.params.iter()), |r| r.get(0))
        .db()?;
    Ok((found, u64::try_from(total).unwrap_or(0)))
}

/// The distinct artist tags of the audio files of the tracks `q` selects (see
/// `ItemRepo::track_artist_tags`): one statement over the same WHERE as `run`, the tag read from
/// `media_info.probe_json` (the MusicTags JSON), an administrator's `track_edit` row first.
pub fn track_artist_tags(conn: &Connection, q: &ItemQuery) -> Result<Vec<String>> {
    const COUNT: &str = "SELECT COUNT(*) FROM item i ";
    const TAGS: &str = "SELECT DISTINCT COALESCE(te.artist, json_extract(m.probe_json, '$.artist')) AS t \
        FROM item i \
        JOIN file f ON f.item_id = i.id AND f.kind = 'audio' AND f.missing_since IS NULL \
          AND f.unreadable_since IS NULL \
        JOIN media_info m ON m.file_id = f.id AND json_valid(m.probe_json) \
        LEFT JOIN track_edit te ON te.item_id = i.id ";
    let mut q = q.clone();
    q.kinds = vec![engine_domain::ItemKind::Track];
    q.ids = Vec::new();
    let built = build(&q, &[], true, &[])?;
    if !built.sql.contains(COUNT) {
        return Err(EngineError::Db("artist tag query".into()));
    }
    let sql = format!(
        "SELECT t FROM ({}) WHERE t IS NOT NULL AND TRIM(t) <> ''",
        built.sql.replacen(COUNT, TAGS, 1)
    );
    let mut stmt = conn.prepare_cached(&sql).db()?;
    let out: Vec<String> = stmt
        .query_map(params_from_iter(built.params.iter()), |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(out)
}

/// See `ItemRepo::track_artist_albums`: one statement over the same WHERE as `run`, with the search
/// text of `q` too, so the index can narrow it to the songs that name somebody.
pub fn track_artist_albums(conn: &Connection, q: &ItemQuery) -> Result<Vec<(String, Id)>> {
    const COUNT: &str = "SELECT COUNT(*) FROM item i ";
    const PAIRS: &str = "SELECT DISTINCT COALESCE(te.artist, json_extract(m.probe_json, '$.artist')) AS t, \
          i.parent_id AS a \
        FROM item i \
        JOIN file f ON f.item_id = i.id AND f.kind = 'audio' AND f.missing_since IS NULL \
          AND f.unreadable_since IS NULL \
        JOIN media_info m ON m.file_id = f.id AND json_valid(m.probe_json) \
        LEFT JOIN track_edit te ON te.item_id = i.id ";
    let mut q = q.clone();
    q.kinds = vec![engine_domain::ItemKind::Track];
    q.ids = Vec::new();
    let built = build(&q, &[], true, &[])?;
    if !built.sql.contains(COUNT) {
        return Err(EngineError::Db("artist album query".into()));
    }
    let sql = format!(
        "SELECT t, a FROM ({}) WHERE t IS NOT NULL AND TRIM(t) <> '' AND a IS NOT NULL",
        built.sql.replacen(COUNT, PAIRS, 1)
    );
    let mut stmt = conn.prepare_cached(&sql).db()?;
    let out: Vec<(String, Id)> = stmt
        .query_map(params_from_iter(built.params.iter()), |r| {
            Ok((r.get(0)?, get_id(r, 1)?))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(out)
}

/// See `ItemRepo::track_genres`: one statement over the same WHERE as `run`.
pub fn track_genres(conn: &Connection, q: &ItemQuery) -> Result<Vec<(String, u64, u64)>> {
    const COUNT: &str = "SELECT COUNT(*) FROM item i ";
    const GENRES: &str = "SELECT v.value AS g, i.id AS t, i.parent_id AS a FROM item i \
        JOIN item_value v ON v.kind = 'genre' AND v.item_id = CASE \
          WHEN EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = i.id AND o.kind = 'genre') THEN i.id \
          WHEN EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = i.parent_id AND o.kind = 'genre') THEN i.parent_id \
          ELSE (SELECT p.parent_id FROM item p WHERE p.id = i.parent_id) END ";
    let mut q = q.clone();
    q.kinds = vec![engine_domain::ItemKind::Track];
    q.ids = Vec::new();
    let built = build(&q, &[], true, &[])?;
    if !built.sql.contains(COUNT) {
        return Err(EngineError::Db("genre query".into()));
    }
    // A song has each of its genres once: counted by album first, nothing has to be told apart.
    let sql = format!(
        "SELECT g, SUM(n), COUNT(a) FROM (SELECT g, a, COUNT(*) AS n FROM ({}) GROUP BY g, a) GROUP BY g",
        built.sql.replacen(COUNT, GENRES, 1)
    );
    let mut stmt = conn.prepare_cached(&sql).db()?;
    let n = |v: i64| u64::try_from(v).unwrap_or(0);
    let out = stmt
        .query_map(params_from_iter(built.params.iter()), |r| {
            Ok((r.get::<_, String>(0)?, n(r.get(1)?), n(r.get(2)?)))
        })
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()?;
    Ok(out)
}

/// See `ItemRepo::distinct`: one statement over the same WHERE as `run`.
pub fn distinct(
    conn: &Connection,
    q: &ItemQuery,
    what: engine_domain::Distinct,
) -> Result<Vec<String>> {
    const COUNT: &str = "SELECT COUNT(*) FROM item i ";
    let head = match what {
        engine_domain::Distinct::Year => "SELECT DISTINCT CAST(i.year AS TEXT) AS t FROM item i ",
        engine_domain::Distinct::Tag => {
            "SELECT DISTINCT TRIM(tg.value) AS t FROM item i \
             JOIN item_value tg ON tg.item_id = i.id AND tg.kind = 'tag' "
        }
    };
    let ids = resolve_ids(conn, &q.ids)?;
    let built = build(q, &ids, true, &[])?;
    if !built.sql.contains(COUNT) {
        return Err(EngineError::Db("distinct query".into()));
    }
    let sql = format!(
        "SELECT t FROM ({}) WHERE t IS NOT NULL AND t <> ''",
        built.sql.replacen(COUNT, head, 1)
    );
    let mut stmt = conn.prepare_cached(&sql).db()?;
    let out: Vec<String> = stmt
        .query_map(params_from_iter(built.params.iter()), |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(out)
}

/// Per root: the visible, unplayed descendants of `kind` (total minus played). One statement.
pub fn unplayed_counts(
    conn: &Connection,
    user: Id,
    visibility: &engine_domain::Visibility,
    kind: engine_domain::ItemKind,
    roots: &[Id],
) -> Result<std::collections::HashMap<Id, u32>> {
    let mut out = std::collections::HashMap::new();
    for chunk in roots.chunks(MAX_LIST) {
        let q = ItemQuery {
            kinds: vec![kind],
            user: Some(user),
            visibility: visibility.clone(),
            hide_missing: true,
            ..ItemQuery::default()
        };
        let mut b = build(&q, &[], true, chunk)?;
        b.push(" GROUP BY d.root");
        let mut stmt = conn.prepare_cached(&b.sql).db()?;
        let rows = stmt
            .query_map(params_from_iter(b.params.iter()), |r| {
                let n = |i: usize| r.get::<_, i64>(i);
                Ok((get_id(r, 0)?, n(1)?, n(2)?, n(3)?, n(4)?))
            })
            .db()?;
        for row in rows {
            let (id, mut total, mut played, named, named_played) = row.db()?;
            // A file without a number (a bonus) keeps no season open, unless there is nothing else.
            if named < total {
                total -= named;
                played -= named_played;
            }
            out.insert(id, u32::try_from((total - played).max(0)).unwrap_or(0));
        }
    }
    for r in roots {
        out.entry(*r).or_insert(0);
    }
    Ok(out)
}

/// The `EXPLAIN QUERY PLAN` detail lines of the page query (tests assert there is no `SCAN item`).
pub fn explain(conn: &Connection, q: &ItemQuery) -> Result<Vec<String>> {
    let ids = resolve_ids(conn, &q.ids)?;
    let page = build_listing(q, &ids, false)?;
    let mut sql = String::from("EXPLAIN QUERY PLAN ");
    sql.push_str(&page.sql);
    let mut stmt = conn.prepare(&sql).db()?;
    let lines: Vec<String> = stmt
        .query_map(params_from_iter(page.params.iter()), |r| r.get(3))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(lines)
}

/// Titles like `item`: same kind, ranked by what they share with it (genres 10 each, tags 5,
/// shared cast and crew 4, studios 3), plus a bonus for the same age rating (5) and for a close
/// year (within 2 years 5, 5 years 3, 10 years 1). Only titles that share at least one genre,
/// tag, studio or person; never the item itself or another copy of it (same `content_key`); one
/// copy per title. The user's visibility is applied in the query. Best first, at most `limit`.
pub fn similar(
    conn: &Connection,
    item: Id,
    visibility: &engine_domain::Visibility,
    limit: u32,
) -> Result<Vec<Id>> {
    let Some(me) = crate::repo::item::resolve(conn, item)? else {
        return Ok(Vec::new());
    };
    if visibility.libraries.as_ref().map_or(0, Vec::len) > MAX_LIST {
        return Err(EngineError::invalid(
            "visibility",
            format!("at most {MAX_LIST} values"),
        ));
    }
    let mut b = Built::new();
    b.push(
        "WITH me AS (SELECT id, kind, content_key, year, official_rating FROM item WHERE id = ?), \
         cand AS ( \
           SELECT v.item_id AS id FROM item_value v JOIN item_value m ON m.kind = v.kind AND m.value = v.value \
             WHERE m.item_id = (SELECT id FROM me) AND v.kind IN ('genre', 'studio', 'tag') \
           UNION \
           SELECT p.item_id FROM item_person p JOIN item_person q ON q.person_id = p.person_id \
             WHERE q.item_id = (SELECT id FROM me)) \
         SELECT id, MAX(score) AS s FROM ( \
           SELECT i.id AS id, i.content_key AS content_key, \
             10 * (SELECT COUNT(*) FROM item_value v WHERE v.item_id = i.id AND v.kind = 'genre' \
                   AND v.value IN (SELECT value FROM item_value WHERE item_id = me.id AND kind = 'genre')) \
             + 5 * (SELECT COUNT(*) FROM item_value v WHERE v.item_id = i.id AND v.kind = 'tag' \
                   AND v.value IN (SELECT value FROM item_value WHERE item_id = me.id AND kind = 'tag')) \
             + 3 * (SELECT COUNT(*) FROM item_value v WHERE v.item_id = i.id AND v.kind = 'studio' \
                   AND v.value IN (SELECT value FROM item_value WHERE item_id = me.id AND kind = 'studio')) \
             + 4 * (SELECT COUNT(DISTINCT p.person_id) FROM item_person p WHERE p.item_id = i.id \
                   AND p.person_id IN (SELECT person_id FROM item_person WHERE item_id = me.id)) \
             + CASE WHEN i.official_rating IS NOT NULL AND i.official_rating = me.official_rating THEN 5 ELSE 0 END \
             + CASE WHEN i.year IS NULL OR me.year IS NULL THEN 0 \
                    WHEN abs(i.year - me.year) <= 2 THEN 5 WHEN abs(i.year - me.year) <= 5 THEN 3 \
                    WHEN abs(i.year - me.year) <= 10 THEN 1 ELSE 0 END AS score \
           FROM cand c JOIN item i ON i.id = c.id, me \
           WHERE i.kind = me.kind AND i.id <> me.id AND i.content_key <> me.content_key AND i.missing_since IS NULL ",
    );
    b.bind(idb(&me).to_vec());
    if let Some(libs) = &visibility.libraries {
        b.push("AND i.library_id IN ");
        b.placeholders(libs.len());
        for l in libs {
            b.bind(idb(l).to_vec());
        }
    }
    push_hidden_libraries(&mut b, &visibility.hidden_libraries);
    push_age_and_tags(&mut b, visibility, &[]);
    b.push(") GROUP BY content_key ORDER BY s DESC, id ASC LIMIT ?");
    b.bind(i64::from(limit.min(ItemQuery::MAX_LIMIT)));
    let mut stmt = conn.prepare_cached(&b.sql).db()?;
    let ids: Vec<Id> = stmt
        .query_map(params_from_iter(b.params.iter()), |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(ids)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Films carry one date only: asked for the newest they are read in the order of the index, as
    /// by the plain date. Only a list with series or artists has to work it out.
    #[test]
    fn the_newest_films_are_read_by_their_date() {
        let sql = |kinds: &[ItemKind], field| {
            let q = ItemQuery {
                kinds: kinds.to_vec(),
                recursive: true,
                sort: vec![(field, SortOrder::Descending)],
                ..ItemQuery::default()
            };
            build(&q, &[], false, &[]).unwrap().sql
        };
        let (new, date) = (SortField::DateLastContentAdded, SortField::DateCreated);
        let films = [ItemKind::Movie];
        assert_eq!(sql(&films, new), sql(&films, date));
        for mixed in [
            &[ItemKind::Movie, ItemKind::Series][..],
            &[ItemKind::Artist],
            &[],
        ] {
            assert_ne!(sql(mixed, new), sql(mixed, date), "{mixed:?}");
        }
    }
}
