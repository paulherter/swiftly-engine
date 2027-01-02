//! Played, favorite, rating and raw user-data writes (Jellyfin `UserPlayedItems`,
//! `UserFavoriteItems`, `UserItems/{id}/Rating|UserData`). Folders cascade to their leaves.

use engine_domain::{EngineError, Id, ItemKind, ItemQuery, ItemRow, Result, UserItemData};

use crate::library::ItemView;
use crate::{Core, Session};

/// A partial write to one item's user data (`POST /UserItems/{id}/UserData`).
#[derive(Debug, Clone, Default)]
pub struct DataPatch {
    pub played: Option<bool>,
    pub is_favorite: Option<bool>,
    pub position_ms: Option<i64>,
    pub play_count: Option<u32>,
    pub rating: Option<Option<f64>>,
    pub last_played_at: Option<Option<i64>>,
    /// The series of this title does not come as the next episode until the person watches more of it.
    pub dismissed: bool,
}

/// The home screen of one user (`GET /swiftly/v1/home`).
#[derive(Debug, Clone)]
pub struct Home {
    pub continue_watching: Vec<ItemView>,
    pub next_up: Vec<ItemView>,
    /// Per visible library, newest first.
    pub latest: Vec<(engine_domain::Library, Vec<ItemView>)>,
    /// Every series an episode of the two lists above belongs to, once.
    pub series: Vec<ItemView>,
    /// Titles like one the person watched lately.
    pub because: Option<crate::Because>,
}

impl Core {
    pub(crate) fn user_data_changed(&self, s: &Session, item: Id, below: bool) {
        engine_domain::EventSink::emit(
            &self.inner.hub,
            engine_domain::Event::UserDataChanged {
                user: s.user.id,
                item,
                below,
            },
        );
    }

    /// Continue watching, next up and the latest items per library, each by its own use case.
    pub fn home(&self, s: &Session, limit: u32) -> Result<Home> {
        let limit = limit.clamp(1, 50);
        let _gate = self.user_gate(s.user.id)?;
        let mut latest = Vec::new();
        for lib in self.views(s)? {
            // Music has its own start page (`/music/home`); the video home never shows it.
            if lib.kind == engine_domain::LibraryKind::Music {
                continue;
            }
            let items = self.latest(s, Some(lib.id), limit)?;
            latest.push((lib, items));
        }
        let continue_watching = self.resume(s, None, limit)?;
        let next_up = self.next_up_uncached(
            s,
            &crate::NextUpQuery {
                series: None,
                parent: None,
                limit,
                start: 0,
                enable_resumable: true,
                date_cutoff: None,
                rewatching: false,
            },
        )?;
        let because = self.because(s, limit)?;
        let mut of: Vec<Id> = continue_watching
            .iter()
            .chain(&next_up)
            .filter_map(|v| v.series.as_ref().map(|x| x.0))
            .collect();
        of.sort();
        of.dedup();
        let rows = self.r().items.by_ids(&of)?.into_values().collect();
        let rows = self.only_visible(s, rows)?;
        let series = self.enrich(s, rows, false)?;
        Ok(Home {
            continue_watching,
            next_up,
            latest,
            series,
            because,
        })
    }

    /// The user data of one visible item (zero values when never touched).
    pub fn user_data_of(&self, s: &Session, id: Id) -> Result<ItemView> {
        self.item(s, id)
    }

    /// What an open client has to redraw after a change of `id`: the item first, then what counts
    /// it (season and series, album and artist), then with `below` what stands under it, at most
    /// one page of each kind. Only what the user may see.
    pub fn changed_user_data(&self, s: &Session, id: Id, below: bool) -> Result<Vec<ItemView>> {
        let item = self.item(s, id)?;
        let (id, kind) = (item.row.id, item.row.kind);
        let mut up = item.row.parent_id;
        let mut out = vec![item];
        while let Some(parent) = up {
            // The length bound ends a broken chain that points back at itself.
            if out.len() > 4 {
                break;
            }
            let Ok(v) = self.item(s, parent) else { break };
            up = v.row.parent_id;
            out.push(v);
        }
        if below {
            // The seasons or albums first: a page is full before a very long list of episodes ends.
            let kinds = match kind {
                ItemKind::Series | ItemKind::Season => [ItemKind::Season, ItemKind::Episode],
                _ => [ItemKind::Album, ItemKind::Track],
            };
            for kind in kinds {
                let page = self.items(
                    s,
                    ItemQuery {
                        parent: Some(id),
                        recursive: true,
                        kinds: vec![kind],
                        limit: ItemQuery::MAX_LIMIT,
                        ..ItemQuery::default()
                    },
                )?;
                out.extend(page.items);
            }
        }
        Ok(out)
    }

    /// The rows a played/unplayed mark on `row` touches: leaves below a container, else itself.
    fn leaves(&self, s: &Session, row: &ItemRow) -> Result<Vec<ItemRow>> {
        let kind = match row.kind {
            ItemKind::Series | ItemKind::Season => ItemKind::Episode,
            ItemKind::Album | ItemKind::Artist => ItemKind::Track,
            _ => return Ok(vec![row.clone()]),
        };
        // Page to the end: a long series is not cut at one page.
        let mut out = Vec::new();
        let mut start = 0;
        loop {
            let page = self.query_rows(ItemQuery {
                parent: Some(row.id),
                recursive: true,
                kinds: vec![kind],
                limit: ItemQuery::MAX_LIMIT,
                start,
                user: Some(s.user.id),
                visibility: self.sight(s),
                ..ItemQuery::default()
            })?;
            let n = page.items.len();
            out.extend(self.only_visible(s, page.items)?);
            if n < ItemQuery::MAX_LIMIT as usize {
                break;
            }
            start += n as u32;
        }
        Ok(out)
    }

    /// Held from reading a user's data to writing it back.
    pub(crate) fn user_data_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner
            .data_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn data_of(&self, s: &Session, row: &ItemRow, now: i64) -> Result<UserItemData> {
        Ok(self
            .r()
            .data
            .get(s.user.id, &row.content_key)?
            .unwrap_or_else(|| UserItemData::new(s.user.id, row.content_key.clone(), now)))
    }

    /// Marks an item (a series or season: every episode) played or unplayed for the user.
    /// `at` is the "date played" the client names. Returns the item as the user sees it.
    pub fn set_played(
        &self,
        s: &Session,
        id: Id,
        played: bool,
        at: Option<i64>,
    ) -> Result<ItemView> {
        let row = self.visible_film(s, id)?;
        let id = row.id;
        let now = self.now();
        let leaves = self.leaves(s, &row)?;
        let mut batch = Vec::with_capacity(leaves.len());
        let lock = self.user_data_lock();
        for chunk in leaves.chunks(500) {
            let keys: Vec<String> = chunk.iter().map(|l| l.content_key.clone()).collect();
            let mut have: std::collections::HashMap<String, UserItemData> = self
                .r()
                .data
                .get_many(s.user.id, &keys)?
                .into_iter()
                .map(|d| (d.content_key.clone(), d))
                .collect();
            for leaf in chunk {
                let mut d = have
                    .remove(&leaf.content_key)
                    .unwrap_or_else(|| UserItemData::new(s.user.id, leaf.content_key.clone(), now));
                d.updated_at = now;
                d.position_ms = 0;
                if played {
                    d.played = true;
                    d.play_count = d.play_count.max(1);
                    d.last_played_at = Some(at.unwrap_or(now));
                } else {
                    d.played = false;
                    d.play_count = 0;
                    d.last_played_at = None;
                }
                batch.push(d);
            }
        }
        // A mark of the series itself goes too (see `ItemKind::played_by_children`).
        if !played
            && row.kind.played_by_children()
            && let Some(mut d) = self.r().data.get(s.user.id, &row.content_key)?
            && (d.played || d.play_count > 0 || d.position_ms > 0 || d.last_played_at.is_some())
        {
            d.played = false;
            d.play_count = 0;
            d.position_ms = 0;
            d.last_played_at = None;
            d.updated_at = now;
            batch.push(d);
        }
        // One transaction: a failure leaves the series as it was.
        self.r().data.set_many(batch)?;
        drop(lock);
        self.forget_next_up(s.user.id);
        self.user_data_changed(s, id, row.kind.played_by_children());
        self.item(s, id)
    }

    pub fn set_favorite(&self, s: &Session, id: Id, favorite: bool) -> Result<ItemView> {
        self.patch_user_data(
            s,
            id,
            DataPatch {
                is_favorite: Some(favorite),
                ..DataPatch::default()
            },
        )
    }

    /// `likes`: true = liked (10), false = disliked (0), `None` = rating removed.
    pub fn set_rating(&self, s: &Session, id: Id, likes: Option<bool>) -> Result<ItemView> {
        self.patch_user_data(
            s,
            id,
            DataPatch {
                rating: Some(likes.map(|l| if l { 10.0 } else { 0.0 })),
                ..DataPatch::default()
            },
        )
    }

    fn dismiss_next(&self, s: &Session, row: &engine_domain::ItemRow) -> Result<()> {
        let mut show = Some(row.clone());
        while let Some(r) = show {
            if r.kind == engine_domain::ItemKind::Series {
                self.r()
                    .data
                    .dismiss_next(s.user.id, &r.content_key, self.now())?;
                self.forget_next_up(s.user.id);
                break;
            }
            show = match r.parent_id {
                Some(p) => self.r().items.by_id(p)?,
                None => None,
            };
        }
        Ok(())
    }

    /// Writes the named fields of one item's data. `played` on a container cascades.
    pub fn patch_user_data(&self, s: &Session, id: Id, patch: DataPatch) -> Result<ItemView> {
        let row = self.visible_film(s, id)?;
        let id = row.id;
        if let Some(p) = patch.played {
            self.set_played(s, id, p, patch.last_played_at.flatten())?;
        }
        if patch.dismissed {
            self.dismiss_next(s, &row)?;
        }
        let rest = DataPatch {
            played: None,
            ..patch
        };
        let touches_row = rest.is_favorite.is_some()
            || rest.position_ms.is_some()
            || rest.play_count.is_some()
            || rest.rating.is_some()
            || (rest.last_played_at.is_some() && patch.played.is_none());
        if touches_row {
            let now = self.now();
            let lock = self.user_data_lock();
            let mut d = self.data_of(s, &row, now)?;
            if let Some(f) = rest.is_favorite {
                // The date moves only when the flag really changes; a repeat keeps the first day.
                if f && (!d.is_favorite || d.favorited_at.is_none()) {
                    d.favorited_at = Some(now);
                } else if !f {
                    d.favorited_at = None;
                }
                d.is_favorite = f;
            }
            if let Some(p) = rest.position_ms {
                if p < 0 {
                    return Err(EngineError::invalid("position", "negative"));
                }
                d.position_ms = p;
                d.position_file = None;
            }
            // Watched or begun, never both. Named together the mark counts.
            if row.kind.watched_or_begun() && d.played && d.position_ms > 0 {
                if patch.played == Some(true) || rest.position_ms.is_none() {
                    d.position_ms = 0;
                } else {
                    d.played = false;
                }
            }
            if let Some(c) = rest.play_count {
                d.play_count = c;
            }
            if let Some(r) = rest.rating {
                if r.is_some_and(|v| !(0.0..=10.0).contains(&v)) {
                    return Err(EngineError::invalid("rating", "outside 0 to 10"));
                }
                d.rating = r;
            }
            if let Some(l) = rest.last_played_at {
                d.last_played_at = l;
            }
            d.updated_at = now;
            self.r().data.set(d)?;
            drop(lock);
            self.forget_next_up(s.user.id);
            self.user_data_changed(s, id, false);
        }
        self.item(s, id)
    }
}
