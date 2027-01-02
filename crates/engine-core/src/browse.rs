//! Browse helpers behind `/Items/Filters`, `/Studios`, `/Years`, `/Persons` and `/Items/Counts`:
//! facets of what a user may see, people, chapters and counts.

use std::collections::BTreeMap;

use engine_domain::{
    EngineError, Id, ItemKind, ItemQuery, Page, PersonRow, Result, SortField, SortOrder,
};

use crate::{Core, Session};

/// Distinct values over the items a query selects.
#[derive(Debug, Clone, Default)]
pub struct Facets {
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub years: Vec<i32>,
    pub official_ratings: Vec<String>,
}

/// Pages of 1000 rows read for one facet request (a bound, like `genres`).
const FACET_PAGES: u32 = 20;
/// Candidates looked at for one `/Persons` request.
const PERSON_SCAN: u32 = 600;

impl Core {
    /// Distinct genres, studios, years and age ratings of the visible items the query selects
    /// (recursive; no kinds given means movies and series).
    pub fn facets(&self, s: &Session, mut query: ItemQuery) -> Result<Facets> {
        query.start = 0;
        query.limit = ItemQuery::MAX_LIMIT;
        query.recursive = true;
        query.sort = Vec::new();
        if query.kinds.is_empty() {
            query.kinds = vec![ItemKind::Movie, ItemKind::Series];
        }
        let mut genres: BTreeMap<String, String> = BTreeMap::new();
        let mut studios: BTreeMap<String, String> = BTreeMap::new();
        let mut years = std::collections::BTreeSet::new();
        let mut ratings: BTreeMap<String, String> = BTreeMap::new();
        for page_no in 0..FACET_PAGES {
            let mut q = query.clone();
            q.start = page_no * ItemQuery::MAX_LIMIT;
            let page = self.items_ex(s, q, false)?;
            let n = page.items.len();
            for v in &page.items {
                if let Some(y) = v.row.year {
                    years.insert(y);
                }
                if let Some(r) = v.row.official_rating.as_ref().filter(|r| !r.is_empty()) {
                    ratings.entry(r.to_lowercase()).or_insert_with(|| r.clone());
                }
                for g in &v.genres {
                    genres.entry(g.to_lowercase()).or_insert_with(|| g.clone());
                }
                for st in &v.studios {
                    studios
                        .entry(st.to_lowercase())
                        .or_insert_with(|| st.clone());
                }
            }
            if n < ItemQuery::MAX_LIMIT as usize {
                break;
            }
        }
        Ok(Facets {
            genres: genres.into_values().collect(),
            studios: studios.into_values().collect(),
            years: years.into_iter().collect(),
            official_ratings: ratings.into_values().collect(),
        })
    }

    /// Films and episodes by picture size, over the whole server and at most a minute old. Administrators only.
    pub fn size_counts(&self, s: &Session) -> Result<[engine_domain::SizeCounts; 2]> {
        const FRESH: std::time::Duration = std::time::Duration::from_secs(60);
        self.require_admin(s)?;
        // Whoever asks meanwhile waits for the one answer.
        let mut last = self
            .inner
            .size_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, n)) = *last
            && at.elapsed() < FRESH
        {
            return Ok(n);
        }
        let n = self.inner.repos.items.size_counts()?;
        *last = Some((std::time::Instant::now(), n));
        Ok(n)
    }

    /// How many visible items of each kind exist (what `/Items/Counts` shows).
    pub fn count_kind(&self, s: &Session, kind: ItemKind) -> Result<u64> {
        let page = self.items_ex(
            s,
            ItemQuery {
                kinds: vec![kind],
                recursive: true,
                limit: 0,
                hide_missing: true,
                sort: vec![(SortField::SortName, SortOrder::Ascending)],
                ..ItemQuery::default()
            },
            false,
        )?;
        Ok(page.total.unwrap_or(0))
    }

    /// People with at least one credit on an item the user may see, A to Z.
    pub fn persons(
        &self,
        s: &Session,
        term: &str,
        start: u32,
        limit: u32,
    ) -> Result<Page<PersonRow>> {
        let Some(m) = &self.inner.meta else {
            return Ok(Page {
                items: Vec::new(),
                total: Some(0),
                start,
            });
        };
        let term: String = term.chars().take(100).collect();
        let mut kept: Vec<PersonRow> = Vec::new();
        let mut offset = 0u32;
        while offset < PERSON_SCAN {
            let batch = m.persons(&term, offset, 100)?;
            let n = batch.len();
            for p in batch {
                if self.person_visible(s, m.as_ref(), p.id)? {
                    kept.push(p);
                }
            }
            offset += 100;
            if n < 100 {
                break;
            }
        }
        let total = kept.len() as u64;
        let items = kept
            .into_iter()
            .skip(start as usize)
            .take(limit as usize)
            .collect();
        Ok(Page {
            items,
            total: Some(total),
            start,
        })
    }

    /// The people a search means with a credit on something the user may see, the closest first.
    pub fn find_persons(
        &self,
        s: &Session,
        search: &engine_domain::search_text::TitleSearch,
        typos: bool,
        limit: usize,
    ) -> Result<Vec<engine_domain::search_text::PersonName>> {
        let Some(m) = &self.inner.meta else {
            return Ok(Vec::new());
        };
        let mut hits: Vec<(u32, engine_domain::search_text::PersonName)> = m
            .names_like(&search.scope(typos))?
            .into_iter()
            .filter_map(|p| Some((search.name(&p.name, typos)?, p)))
            .collect();
        hits.sort_by(|(a, x), (b, y)| (a, &x.name, x.id).cmp(&(b, &y.name, y.id)));
        let mut kept = Vec::new();
        for (_, p) in hits.into_iter().take(PERSON_SCAN as usize) {
            if kept.len() >= limit {
                break;
            }
            if self.person_visible(s, m.as_ref(), p.id)? {
                kept.push(p);
            }
        }
        Ok(kept)
    }

    fn person_visible(&self, s: &Session, m: &dyn engine_domain::MetaRepo, id: Id) -> Result<bool> {
        let ids = m.person_items(id)?;
        if ids.is_empty() {
            return Ok(false);
        }
        let page = self.items_ex(
            s,
            ItemQuery {
                limit: 1,
                skip_total: true,
                ..Self::titles_among(ids)
            },
            false,
        )?;
        Ok(!page.items.is_empty())
    }

    /// One person by name, when they are credited on something the user may see.
    pub fn person_by_name(&self, s: &Session, name: &str) -> Result<PersonRow> {
        let m = self.inner.meta.as_ref().ok_or(EngineError::NotFound)?;
        let p = m.person_by_name(name)?.ok_or(EngineError::NotFound)?;
        if self.person_visible(s, m.as_ref(), p.id)? {
            Ok(p)
        } else {
            Err(EngineError::NotFound)
        }
    }

    /// Chapter marks of a file as `(start_ms, name)`.
    pub fn chapters(&self, file: Id) -> Result<Vec<(i64, Option<String>)>> {
        self.r().files.chapters(file)
    }

    /// Replaces the chapter marks of a file (used by the probe jobs).
    pub fn set_chapters(&self, file: Id, chapters: &[(i64, Option<String>)]) -> Result<()> {
        self.r().files.set_chapters(file, chapters)
    }
}
