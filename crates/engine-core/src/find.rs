//! A search inside a list: what `/Items?searchTerm=` and the Subsonic search answer with. The same
//! understanding of a title as [`Core::find_titles`], with the filters, the order and the pages of
//! a list around it.

use std::collections::{HashMap, HashSet};

use engine_domain::search_text::{TitleRow, TitleSearch};
use engine_domain::{Id, ItemKind, ItemQuery, ItemRow, Page, Result};

use crate::library::{ItemView, Shown, TitleSeen};
use crate::{Core, Session};

const MUSIC: [ItemKind; 3] = [ItemKind::Artist, ItemKind::Album, ItemKind::Track];
/// Every kind a list shows without music (an extra belongs to its film).
const OTHERS: [ItemKind; 11] = [
    ItemKind::Movie,
    ItemKind::Video,
    ItemKind::Series,
    ItemKind::Season,
    ItemKind::Episode,
    ItemKind::Collection,
    ItemKind::Photo,
    ItemKind::PhotoAlbum,
    ItemKind::Book,
    ItemKind::AudioBook,
    ItemKind::Folder,
];
/// The most hits an app gets in an order of its own; more of them than this are the least close.
const SORTED_MOST: usize = 5_000;
/// How many hits are counted at a time behind the page.
const COUNTED: usize = 2_000;
/// Behind every hit by its title: songs that only name the artist somebody looks for.
const BY_ARTIST: u32 = u32::MAX / 2;

fn closeness(search: &TitleSearch, t: &TitleRow, typos: bool) -> Option<u32> {
    search.closeness(t, typos).or_else(|| {
        let n = search.name(t.artist.as_deref()?, false)?;
        Some(BY_ARTIST.saturating_add(n))
    })
}

impl Core {
    /// The titles of `query` that `text` means: the closest first, or in the order of
    /// `query.sort` when it names one. `query.search` is not read, and `query.limit` may be more
    /// than a page. `guess`: when nothing is written like this, also what is spelled differently.
    pub fn search_items(
        &self,
        s: &Session,
        mut query: ItemQuery,
        text: &str,
        guess: bool,
        with_sources: bool,
    ) -> Result<Page<ItemView>> {
        query.search = None;
        let asked = Shown::of(&query);
        let search = TitleSearch::new(text);
        self.scoped(|| {
            let (mut rows, mut total) = self.search_rows(s, &query, &search, false)?;
            if total == 0 && guess && self.may_guess(s, &query.kinds, text)? {
                (rows, total) = self.search_rows(s, &query, &search, true)?;
            }
            Ok(Page {
                items: self.enrich_for(s, rows, with_sources, asked)?,
                total: Some(total),
                start: query.start,
            })
        })
    }

    /// Whether other spellings of `text` may be looked for: the words are long enough, and nothing
    /// of the same sort (music, or everything else) is written like this. An app that asks for
    /// albums and songs one after the other gets no guess beside the artist that was meant.
    pub fn may_guess(&self, s: &Session, kinds: &[ItemKind], text: &str) -> Result<bool> {
        let search = TitleSearch::new(text);
        if !search.may_be_misspelled() {
            return Ok(false);
        }
        let music = kinds.is_empty() || kinds.iter().any(|k| MUSIC.contains(k));
        let others = kinds.is_empty() || kinds.iter().any(|k| !MUSIC.contains(k));
        let mut all: Vec<ItemKind> = Vec::new();
        if music {
            all.extend(MUSIC);
        }
        if others {
            all.extend(OTHERS);
        }
        Ok(self
            .find_titles(s, &all, &search, false, 1, false)?
            .is_empty()
            && (!music || self.guests_matching(s, text, 1)?.is_empty()))
    }

    /// The rows of one page and how many hits there are.
    fn search_rows(
        &self,
        s: &Session,
        query: &ItemQuery,
        search: &TitleSearch,
        typos: bool,
    ) -> Result<(Vec<ItemRow>, u64)> {
        let kinds: Vec<ItemKind> = if query.kinds.is_empty() {
            MUSIC.into_iter().chain(OTHERS).collect()
        } else {
            query.kinds.clone()
        };
        let named: HashSet<Id> = query.ids.iter().copied().collect();
        let mut hits: Vec<(u32, String, Id)> = self
            .r()
            .items
            .titles_like(&kinds, &search.scope(typos))?
            .into_iter()
            .filter(|t| named.is_empty() || named.contains(&t.id))
            .filter_map(|t| Some((closeness(search, &t, typos)?, t.sort_title, t.id)))
            .collect();
        hits.sort_unstable();
        let (start, limit) = (query.start as usize, query.limit as usize);
        let of = |ids: Vec<Id>, limit: u32, skip_total: bool| ItemQuery {
            ids,
            own_ids: true,
            start: 0,
            limit,
            skip_total,
            ..query.clone()
        };
        let mut seen = TitleSeen::default();
        if !query.sort.is_empty() {
            hits.truncate(SORTED_MOST);
            // An empty `ids` list means "no id filter".
            if hits.is_empty() {
                return Ok((Vec::new(), 0));
            }
            let ids = hits.into_iter().map(|h| h.2).collect();
            let (mut rows, _, _) =
                self.listed_rows(s, of(ids, ItemQuery::MAX_LIMIT, true), Some(SORTED_MOST))?;
            seen.note(self, &rows)?;
            rows.retain(|r| seen.first(self, r));
            let total = rows.len() as u64;
            return Ok((rows.into_iter().skip(start).take(limit).collect(), total));
        }
        let need = start.saturating_add(limit);
        let mut kept: Vec<ItemRow> = Vec::new();
        let mut behind = 0u64;
        let mut hits = hits.into_iter().map(|h| h.2).peekable();
        let mut many = need.saturating_mul(2).clamp(20, 100);
        while hits.peek().is_some() {
            if kept.len() >= need {
                if query.skip_total {
                    break;
                }
                // Behind the page nothing is read, only counted.
                let ids: Vec<Id> = hits.by_ref().take(COUNTED).collect();
                let (_, n, _) = self.listed_rows(s, of(ids, 1, false), None)?;
                behind += n.unwrap_or(0);
                continue;
            }
            let ids: Vec<Id> = hits.by_ref().take(many).collect();
            let (rows, _, _) =
                self.listed_rows(s, of(ids.clone(), ItemQuery::MAX_LIMIT, true), None)?;
            seen.note(self, &rows)?;
            let mut rows: HashMap<Id, ItemRow> = rows.into_iter().map(|r| (r.id, r)).collect();
            for id in ids {
                if let Some(row) = rows.remove(&id)
                    && seen.first(self, &row)
                {
                    kept.push(row);
                }
            }
            // Somebody who may see little is not asked for in small steps.
            many = 500;
        }
        let total = kept.len() as u64 + behind;
        Ok((kept.into_iter().skip(start).take(limit).collect(), total))
    }
}
