//! The library as Simkl sees it: films and episodes with their ids, and one person's marks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use engine_core::{Core, TitleSight};
use engine_db::Store;
use engine_domain::{
    Id, ItemKind, ItemQuery, ItemRepo, ItemRow, Provider, ProviderRefRepo, Result, SettingRepo,
    ShelfTitle, UserItemData, UserItemDataRepo, WatchShelf, WatchSyncRepo, watch_keys,
};
use engine_requests::crypto::Seal;
use engine_scrobble::simkl::{Simkl, SimklConfig};

use crate::VERSION;

struct Shelf {
    store: Store,
    core: Core,
}

impl Shelf {
    /// The series of each of these episodes.
    fn series_of(&self, rows: &[ItemRow]) -> Result<HashMap<Id, ItemRow>> {
        let up = |rows: &mut dyn Iterator<Item = &ItemRow>| {
            let ids: HashSet<Id> = rows.filter_map(|r| r.parent_id).collect();
            ItemRepo::by_ids(&self.store, &ids.into_iter().collect::<Vec<_>>())
        };
        let above = up(&mut rows.iter().filter(|r| r.kind == ItemKind::Episode))?;
        let top = up(&mut above.values())?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let a = above.get(&r.parent_id?)?;
                let s = match a.kind {
                    ItemKind::Series => a,
                    _ => top.get(&a.parent_id?)?,
                };
                Some((r.id, s.clone()))
            })
            .collect())
    }

    fn titles(&self, user: Id, rows: &[ItemRow]) -> Result<Vec<ShelfTitle>> {
        let series = self.series_of(rows)?;
        let keys: Vec<String> = rows.iter().map(|r| r.content_key.clone()).collect();
        let data: HashMap<String, UserItemData> =
            UserItemDataRepo::get_many(&self.store, user, &keys)?
                .into_iter()
                .map(|d| (d.content_key.clone(), d))
                .collect();
        Ok(rows
            .iter()
            .filter_map(|r| {
                let (of, episode) = match r.kind {
                    ItemKind::Movie => (r, None),
                    ItemKind::Episode => {
                        let n = r.numbers.as_ref().filter(|n| !n.abs_provisional)?;
                        let (s, first) = (n.season?, n.episode?);
                        let last = n.end_episode.unwrap_or(first).clamp(first, first + 50);
                        (series.get(&r.id)?, Some((s, first, last)))
                    }
                    _ => return None,
                };
                let keys = watch_keys(&of.provider_ids, episode.map(|(s, e, _)| (s, e)));
                let d = data.get(&r.content_key);
                (!keys.is_empty()).then(|| ShelfTitle {
                    item: r.id,
                    keys,
                    ids: of
                        .provider_ids
                        .iter()
                        .filter(|(p, _)| {
                            matches!(p, Provider::Tmdb | Provider::Imdb | Provider::Tvdb)
                        })
                        .cloned()
                        .collect(),
                    episode,
                    played: d.is_some_and(|d| d.played),
                    begun: d.is_some_and(|d| d.position_ms > 0),
                    last_played_at: d.and_then(|d| d.last_played_at),
                })
            })
            .collect())
    }

    fn open_to(&self, user: Id, rows: Vec<ItemRow>) -> Result<Vec<ItemRow>> {
        let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        let sights = self.core.title_sights(user, &ids)?;
        Ok(rows
            .into_iter()
            .filter(|r| sights.get(&r.id) == Some(&TitleSight::Open))
            .collect())
    }
}

impl WatchShelf for Shelf {
    fn watched(&self, user: Id, since: i64) -> Result<Vec<ShelfTitle>> {
        let mut out = Vec::new();
        let keys: Vec<String> = UserItemDataRepo::list_for_user(&self.store, user)?
            .into_iter()
            .filter(|d| d.played && d.updated_at >= since)
            .map(|d| d.content_key)
            .collect();
        for part in keys.chunks(500) {
            let mut ids = Vec::new();
            for k in part {
                ids.extend(ItemRepo::find_by_content_key(&self.store, k)?);
            }
            let rows: Vec<ItemRow> = ItemRepo::by_ids(&self.store, &ids)?
                .into_values()
                .filter(|r| matches!(r.kind, ItemKind::Movie | ItemKind::Episode))
                .collect();
            out.extend(self.titles(user, &rows)?);
        }
        Ok(out)
    }

    fn find(&self, user: Id, keys: &[String]) -> Result<Vec<ShelfTitle>> {
        let wanted: HashSet<&str> = keys.iter().map(String::as_str).collect();
        // `m:tmdb:603`, `e:tmdb:1399:1:2`: each film and series is looked up once.
        let heads: HashSet<(bool, &str, &str)> = keys
            .iter()
            .filter_map(|k| {
                let mut p = k.split(':');
                Some((p.next()? == "m", p.next()?, p.next()?))
            })
            .collect();
        let mut out: Vec<ShelfTitle> = Vec::new();
        let mut seen = HashSet::new();
        for (film, provider, id) in heads {
            let Some(p) = [Provider::Tmdb, Provider::Tvdb, Provider::Imdb]
                .into_iter()
                .find(|p| p.as_str() == provider)
            else {
                continue;
            };
            let kind = if film {
                ItemKind::Movie
            } else {
                ItemKind::Series
            };
            let ids = ProviderRefRepo::find(&self.store, p, id)?;
            if ids.is_empty() {
                continue;
            }
            for row in ItemRepo::by_ids(&self.store, &ids)?.into_values() {
                if row.kind != kind || !seen.insert(row.id) {
                    continue;
                }
                if film {
                    let rows = self.open_to(user, vec![row])?;
                    out.extend(self.titles(user, &rows)?);
                    continue;
                }
                let mut start = 0;
                loop {
                    let page = ItemRepo::query(
                        &self.store,
                        &ItemQuery {
                            parent: Some(row.id),
                            recursive: true,
                            kinds: vec![ItemKind::Episode],
                            limit: ItemQuery::MAX_LIMIT,
                            start,
                            hide_missing: true,
                            ..ItemQuery::default()
                        },
                    )?
                    .items;
                    let n = page.len();
                    let rows = self.open_to(user, page)?;
                    out.extend(self.titles(user, &rows)?);
                    if n < ItemQuery::MAX_LIMIT as usize {
                        break;
                    }
                    start += ItemQuery::MAX_LIMIT;
                }
            }
        }
        out.retain(|t| t.keys.iter().any(|k| wanted.contains(k.as_str())));
        Ok(out)
    }

    fn mark(&self, user: Id, titles: &[(Id, Option<i64>)]) -> Result<()> {
        self.core.mark_watched_outside(user, titles)
    }
}

pub fn build(
    store: &Store,
    core: &Core,
    master: &[u8],
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Simkl {
    Simkl::new(SimklConfig {
        repo: Arc::new(store.clone()) as Arc<dyn WatchSyncRepo>,
        settings: Arc::new(store.clone()) as Arc<dyn SettingRepo>,
        shelf: Arc::new(Shelf {
            store: store.clone(),
            core: core.clone(),
        }),
        seal: Seal::new(master),
        clock,
        version: VERSION.to_owned(),
        imitation: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use engine_domain::{
        Confidence, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, Numbers, ParentRef, UserRepo,
    };

    use super::*;

    fn put(
        s: &Store,
        library: Id,
        kind: ItemKind,
        name: &str,
        parent: Option<Id>,
        tmdb: Option<&str>,
        number: Option<(u32, u32)>,
    ) -> Id {
        ItemRepo::upsert_batch(
            s,
            vec![ItemUpsert {
                library,
                kind,
                parent: parent.map(ParentRef::Existing),
                existing: None,
                logical_key: format!("{library}:{name}"),
                content_key: format!("{kind:?}:{name}"),
                title: name.into(),
                original_title: None,
                sort_title: name.into(),
                year: None,
                premiere_at: None,
                numbers: number.map(|(season, episode)| Numbers {
                    season: Some(season),
                    episode: Some(episode),
                    ..Numbers::default()
                }),
                confidence: Confidence::Strict,
                provider_ids: tmdb
                    .map(|t| (Provider::Tmdb, t.to_owned()))
                    .into_iter()
                    .collect(),
                files: vec![],
            }],
        )
        .unwrap()[0]
    }

    fn library(s: &Store, root: &std::path::Path, name: &str, kind: LibraryKind) -> Id {
        let root = root.join("media").join(name);
        std::fs::create_dir_all(&root).unwrap();
        LibraryRepo::create(
            s,
            NewLibrary {
                name: name.into(),
                kind,
                roots: vec![root],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap()
        .id
    }

    #[tokio::test]
    async fn titles_are_found_by_their_ids_marked_with_their_time_and_hidden_ones_stay_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = crate::Config {
            config_dir: tmp.path().join("config"),
            cache_dir: tmp.path().join("cache"),
            media_dir: tmp.path().join("media"),
            admin_user: Some("alice".into()),
            admin_password: Some("correct horse".into()),
            discovery: false,
            ..crate::Config::default()
        };
        std::fs::create_dir_all(&cfg.media_dir).unwrap();
        let app = crate::boot_with_key(&cfg, crate::default_scanner(), None);
        let (store, core) = (app.store().unwrap().clone(), app.core.clone().unwrap());
        let user = UserRepo::by_name(&store, "alice").unwrap().unwrap().id;
        let films = library(&store, tmp.path(), "films", LibraryKind::Movies);
        let shows = library(&store, tmp.path(), "shows", LibraryKind::Shows);
        let (movie, episode) = (ItemKind::Movie, ItemKind::Episode);
        let film = put(&store, films, movie, "film", None, Some("603"), None);
        let other = put(&store, films, movie, "other", None, Some("604"), None);
        put(&store, films, movie, "nameless", None, None, None);
        let (series, season) = (ItemKind::Series, ItemKind::Season);
        let show = put(&store, shows, series, "show", None, Some("500"), None);
        let one = put(&store, shows, season, "s1", Some(show), None, None);
        let e1 = put(&store, shows, episode, "e1", Some(one), None, Some((1, 1)));
        let e2 = put(&store, shows, episode, "e2", Some(one), None, Some((1, 2)));
        let shelf = Shelf {
            store: store.clone(),
            core,
        };

        let keys = ["m:tmdb:603", "e:tmdb:500:1:2", "e:tmdb:500:1:9", "m:tmdb:1"];
        let keys: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
        let found: HashSet<Id> = shelf
            .find(user, &keys)
            .unwrap()
            .iter()
            .map(|t| t.item)
            .collect();
        assert_eq!(found, HashSet::from([film, e2]));
        assert!(shelf.watched(user, 0).unwrap().is_empty());

        shelf
            .mark(user, &[(film, Some(1_700_000_000_000)), (e1, None)])
            .unwrap();
        // A second word never changes a mark that is there.
        shelf
            .mark(user, &[(film, Some(1_710_000_000_000))])
            .unwrap();
        let mut seen = shelf.watched(user, 0).unwrap();
        seen.sort_by_key(|t| t.episode);
        assert_eq!(seen.len(), 2);
        assert_eq!(
            (seen[0].item, seen[0].last_played_at),
            (film, Some(1_700_000_000_000))
        );
        assert_eq!((seen[1].item, seen[1].last_played_at), (e1, None));
        assert_eq!(seen[1].keys, ["e:tmdb:500:1:1"]);
        assert_eq!(seen[1].ids, [(Provider::Tmdb, "500".to_owned())]);

        // What the person may not see is neither found nor marked.
        let mut p = UserRepo::get(&store, user).unwrap().unwrap().policy;
        p.is_administrator = false;
        p.enable_all_folders = false;
        p.enabled_folders = vec![shows];
        UserRepo::set_policy(&store, user, p).unwrap();
        assert!(shelf.find(user, &["m:tmdb:604".into()]).unwrap().is_empty());
        shelf.mark(user, &[(other, None)]).unwrap();
        assert_eq!(shelf.watched(user, 0).unwrap().len(), 2);
    }
}
