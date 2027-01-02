//! Marks that come from a service outside (see `engine_domain::WatchShelf`).

use std::collections::{HashMap, HashSet};

use engine_domain::{Id, ItemKind, Result, UserItemData};

use crate::{Core, Session, TitleSight};

impl Core {
    /// Marks films and episodes watched for this person, each with the time it was watched
    /// (`None`: nobody knows). Only what the person may see; what is watched already stays as it is,
    /// and nothing is ever unmarked. No history entry and no webhook: nothing was played here.
    pub fn mark_watched_outside(&self, user: Id, titles: &[(Id, Option<i64>)]) -> Result<()> {
        let Some(user) = self.r().users.get(user)? else {
            return Ok(());
        };
        let s = Session::of_user(user);
        let now = self.now();
        let mut told = HashSet::new();
        for part in titles.chunks(500) {
            let ids: Vec<Id> = part.iter().map(|(id, _)| *id).collect();
            let sights = self.title_sights(s.user.id, &ids)?;
            let rows = self.r().items.by_ids(&ids)?;
            let open: Vec<_> = part
                .iter()
                .filter(|(id, _)| sights.get(id) == Some(&TitleSight::Open))
                .filter_map(|(id, at)| Some((rows.get(id)?, *at)))
                .filter(|(r, _)| matches!(r.kind, ItemKind::Movie | ItemKind::Episode))
                .collect();
            let keys: Vec<String> = open.iter().map(|(r, _)| r.content_key.clone()).collect();
            let lock = self.user_data_lock();
            let mut have: HashMap<String, UserItemData> = self
                .r()
                .data
                .get_many(s.user.id, &keys)?
                .into_iter()
                .map(|d| (d.content_key.clone(), d))
                .collect();
            let mut batch = Vec::new();
            for (row, at) in open {
                let mut d = have
                    .remove(&row.content_key)
                    .unwrap_or_else(|| UserItemData::new(s.user.id, row.content_key.clone(), now));
                if d.played {
                    continue;
                }
                d.played = true;
                d.play_count = d.play_count.max(1);
                d.position_ms = 0;
                d.position_file = None;
                d.last_played_at = d.last_played_at.max(at.map(|t| t.min(now)));
                d.updated_at = now;
                batch.push(d);
                // An open page draws a series again once, not once per episode.
                told.insert(match row.kind {
                    ItemKind::Episode => row.parent_id.unwrap_or(row.id),
                    _ => row.id,
                });
            }
            self.r().data.set_many(batch)?;
            drop(lock);
        }
        self.forget_next_up(s.user.id);
        for id in told {
            self.user_data_changed(&s, id, true);
        }
        Ok(())
    }
}
