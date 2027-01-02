//! What somebody wrote on a title by hand in Jellyfin stays written here: name, description, genres, studios,
//! tags, age rating and the name it sorts under. Jellyfin says what is by hand with its locks (a field, or
//! the whole title); a sort title is only ever by hand. Here those fields are locked too, so no
//! provider writes over them.
//!
//! A field that is locked here already, or that an earlier import brought, stays as it is: somebody here had
//! the last word.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_db::repo::{meta, misc};
use engine_db::sync::Tx;
use engine_domain::meta::field;
use engine_domain::{Id, MetaPatch, Result};
use rusqlite::Connection;

use crate::jellyfin::{guid, has_column, has_table, sql};
use crate::plan::Plan;
use crate::source::SrcDb;
use crate::stock::Stock;

/// Reads the titles with something by hand in a `jellyfin.db` of 10.11 and newer.
pub(crate) fn read(c: &Connection, db: &mut SrcDb) -> Result<()> {
    const COLS: [&str; 7] = [
        "IsLocked",
        "ForcedSortName",
        "Overview",
        "Genres",
        "Studios",
        "Tags",
        "OfficialRating",
    ];
    if !has_table(c, "BaseItemMetadataFields")
        || !COLS.iter().all(|n| has_column(c, "BaseItems", n))
    {
        return Ok(());
    }
    let mut locks: HashMap<Id, Vec<i64>> = HashMap::new();
    let mut st = c
        .prepare("SELECT ItemId, Id FROM BaseItemMetadataFields")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(sql)?;
    for row in rows {
        let (item, n) = row.map_err(sql)?;
        if let Some(item) = guid(&item) {
            locks.entry(item).or_default().push(n);
        }
    }
    let mut st = c
        .prepare(
            "SELECT Id, IsLocked, ForcedSortName, Name, Overview, Genres, Studios, Tags, OfficialRating FROM BaseItems b \
             WHERE (Type LIKE '%Movies.Movie' OR Type LIKE '%TV.Series') AND (IsLocked = 1 OR ForcedSortName <> '' \
               OR EXISTS (SELECT 1 FROM BaseItemMetadataFields f WHERE f.ItemId = b.Id))",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            let t = |i: usize| r.get::<_, Option<String>>(i);
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                [t(2)?, t(3)?, t(4)?, t(5)?, t(6)?, t(7)?, t(8)?],
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (id, all, [sort, name, overview, genres, studios, tags, rating]) = row.map_err(sql)?;
        let Some(id) = guid(&id) else { continue };
        let list = |t: Option<String>| {
            let t = t.unwrap_or_default();
            t.split('|').map(str::to_owned).collect::<Vec<_>>()
        };
        let locks = locks.remove(&id).unwrap_or_default();
        let by_hand = |name: &str| {
            all || locks
                .iter()
                .any(|n| LOCKS.iter().any(|(k, f)| k == n && *f == name))
        };
        let w = Written {
            sort,
            name,
            overview,
            genres: list(genres),
            studios: list(studios),
            tags: list(tags),
            rating,
        };
        db.own.extend(w.patch(by_hand).map(|p| (id, p)));
    }
    Ok(())
}

/// Jellyfin's `MetadataField` numbers and names and the field here.
pub(crate) const LOCKS: [(i64, &str); 6] = [
    (1, field::GENRES),
    (3, field::STUDIOS),
    (4, field::TAGS),
    (5, field::TITLE),
    (6, field::OVERVIEW),
    (8, field::OFFICIAL_RATING),
];

/// The texts of one title over there.
#[derive(Default)]
pub(crate) struct Written {
    /// The name it sorts under, when somebody gave it one.
    pub sort: Option<String>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub tags: Vec<String>,
    pub rating: Option<String>,
}

impl Written {
    /// What of it is by hand, `None` when nothing is. An empty field is no answer: a provider fills it.
    pub(crate) fn patch(self, by_hand: impl Fn(&str) -> bool) -> Option<MetaPatch> {
        let text = |t: Option<String>, f: &str| {
            let t = t.map(|t| t.trim().to_owned())?;
            (by_hand(f) && !t.is_empty()).then_some(t)
        };
        let list = |l: Vec<String>, f: &str| {
            let mut seen = HashSet::new();
            let mut l: Vec<String> = l.into_iter().map(|t| t.trim().to_owned()).collect();
            l.retain(|t| !t.is_empty() && seen.insert(t.to_lowercase()));
            (by_hand(f) && !l.is_empty()).then_some(l)
        };
        let p = MetaPatch {
            title: text(self.name, field::TITLE),
            sort_title: self
                .sort
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty()),
            overview: text(self.overview, field::OVERVIEW),
            genres: list(self.genres, field::GENRES),
            studios: list(self.studios, field::STUDIOS),
            tags: list(self.tags, field::TAGS),
            official_rating: text(self.rating, field::OFFICIAL_RATING),
            ..MetaPatch::default()
        };
        (!engine_domain::patch_fields(&p).is_empty()).then_some(p)
    }
}

/// The fields an import took over already, by the title over there.
pub(crate) const TAKEN: &str = "import.own";

/// What the store says about the texts of its titles.
#[derive(Default)]
pub(crate) struct Here {
    locked: HashMap<Id, Vec<String>>,
    taken: BTreeMap<String, BTreeSet<String>>,
}

impl Here {
    pub fn read(c: &Connection) -> Result<Here> {
        let mut st = c
            .prepare("SELECT id, locked_fields FROM item WHERE locked_fields <> '[]'")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                let locked: String = r.get(1)?;
                let locked = serde_json::from_str(&locked).unwrap_or_default();
                Ok((engine_db::sql::get_id(r, 0)?, locked))
            })
            .map_err(sql)?;
        Ok(Here {
            locked: rows.collect::<rusqlite::Result<_>>().map_err(sql)?,
            taken: misc::setting_get(c, TAKEN)?
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
        })
    }
}

/// Fills `plan.own` once the titles are matched, and says so in `stock`: who may see a title is judged by
/// the age rating and the tags it is about to get. Each field comes along once: whoever opens it
/// again here wants the provider's.
pub(crate) fn plan(plan: &mut Plan, jf: &SrcDb, mut here: Here, stock: &mut Stock) {
    if jf.own.is_empty() {
        return;
    }
    let same: HashMap<Id, Id> = plan.report.same.iter().copied().collect();
    let mut seen = HashSet::new();
    for (there, p) in &jf.own {
        let Some(id) = same.get(there).copied() else {
            continue;
        };
        let taken = here.taken.entry(there.to_string()).or_default();
        let locked = here.locked.get(&id);
        let was = taken.clone();
        taken.extend(engine_domain::patch_fields(p));
        // Two versions of one film over there are one title here: the first one counts.
        if !seen.insert(id) {
            continue;
        }
        let open = |f: &str| !was.contains(f) && !locked.is_some_and(|l| l.iter().any(|l| l == f));
        let mut p = p.clone();
        p.title = p.title.filter(|_| open(field::TITLE));
        p.sort_title = p.sort_title.filter(|_| open(field::SORT_TITLE));
        p.overview = p.overview.filter(|_| open(field::OVERVIEW));
        p.genres = p.genres.filter(|_| open(field::GENRES));
        p.studios = p.studios.filter(|_| open(field::STUDIOS));
        p.tags = p.tags.filter(|_| open(field::TAGS));
        p.official_rating = p.official_rating.filter(|_| open(field::OFFICIAL_RATING));
        if engine_domain::patch_fields(&p).is_empty() {
            continue;
        }
        if let Some(i) = stock.items.get_mut(&id) {
            if let Some(t) = &p.title {
                i.title.clone_from(t);
            }
            if let Some(t) = &p.tags {
                i.tags.clone_from(t);
            }
            if p.official_rating.is_some() {
                i.rating.clone_from(&p.official_rating);
            }
        }
        plan.own.push((id, p));
    }
    plan.settings.push((TAKEN, serde_json::json!(here.taken)));
    plan.report.own = u32::try_from(plan.own.len()).unwrap_or(u32::MAX);
}

/// Notes the locks that come with them. Not before the limits of the old server were put on the titles: a lock in
/// the stock is the word of somebody here, and that one is left alone.
pub(crate) fn lock(plan: &Plan, stock: &mut Stock) {
    for (id, p) in &plan.own {
        if let Some(i) = stock.items.get_mut(id) {
            i.locked.extend(engine_domain::patch_fields(p));
        }
    }
}

pub(crate) fn apply(tx: &mut Tx<'_>, own: &[(Id, MetaPatch)]) -> Result<()> {
    let now = tx.now();
    for (id, p) in own {
        meta::edit(tx, *id, p, now)?;
    }
    Ok(())
}
