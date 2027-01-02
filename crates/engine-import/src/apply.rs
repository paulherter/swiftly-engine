//! Writes a plan in ONE transaction: everything lands or nothing does.

use std::collections::HashMap;

use engine_db::Store;
use engine_db::repo::{item, misc, user, userdata};
use engine_domain::{Id, NewUser, ProviderRef, Result};
use rusqlite::params;

use crate::plan::Plan;

pub fn apply(store: &Store, plan: Plan) -> Result<()> {
    store.db().write_blocking(move |tx| {
        let now = tx.now();
        let mut ids: Vec<Id> = Vec::with_capacity(plan.users.len());
        for u in &plan.users {
            match (&u.existing, &u.new) {
                (Some(id), _) => {
                    if let Some(h) = &u.adopt_hash {
                        user::set_password_hash(tx, *id, Some(h))?;
                        misc::setting_remove(tx, engine_domain::BOOTSTRAP_PASSWORD_USER)?;
                        // The sealed music-app copy belongs to the old password (inert anyway).
                        const SEALED: &str = "subsonic.account_passwords";
                        if let Some(serde_json::Value::Object(mut m)) =
                            misc::setting_get(tx.conn(), SEALED)?
                            && m.remove(&id.to_string()).is_some()
                        {
                            misc::setting_set(tx, SEALED, &serde_json::Value::Object(m), now)?;
                        }
                    }
                    if let Some((policy, config)) = &u.rights {
                        user::set_policy(tx, *id, policy)?;
                        user::set_config(tx, *id, config)?;
                    }
                    ids.push(*id);
                }
                (None, Some(n)) => {
                    let id = user::create(
                        tx,
                        NewUser {
                            name: n.name.clone(),
                            password_hash: n.hash.clone(),
                            policy: n.policy.clone(),
                            now,
                        },
                    )?;
                    // New here like anybody else: what the move knows goes on top of the usual start.
                    let mut config = engine_domain::start_config();
                    if let (Some(all), Some(own)) = (config.as_object_mut(), n.config.as_object()) {
                        all.extend(own.clone());
                    }
                    user::set_config(tx, id, &config)?;
                    if n.hash.is_none() {
                        // Closed until the first password: `User::password_missing`.
                        user::set_auth_provider(tx, id, engine_domain::model::MOVED)?;
                    }
                    ids.push(id);
                }
                (None, None) => ids.push(Id::default()),
            }
        }
        for (u, id) in plan.users.iter().zip(&ids) {
            if let Some(alias) = u.alias {
                user::add_alias(tx, *id, alias, "jellyfin", now)?;
            }
        }
        if plan.enable_transcoding {
            misc::setting_set(
                tx,
                crate::plan::TRANSCODING_SETTING,
                &serde_json::Value::Bool(true),
                now,
            )?;
        }
        for (old, new) in &plan.redirects {
            item::add_redirect(tx, *old, *new, "jellyfin-import", now)?;
        }
        for (id, ms) in &plan.added_at {
            tx.conn()
                .execute(
                    "UPDATE item SET added_at = ?2, added_pinned = 1 WHERE id = ?1",
                    params![id.as_bytes().as_slice(), ms],
                )
                .map_err(engine_db::sql::map_sql)?;
            tx.touch_item(*id);
        }
        for p in &plan.providers {
            misc::provider_set(
                tx,
                &ProviderRef {
                    item_id: p.item,
                    provider: p.provider,
                    external_id: p.value.clone(),
                    confidence: Some(1.0),
                    fetched_at: now,
                },
            )?;
            if matches!(
                p.provider,
                engine_domain::Provider::Tmdb
                    | engine_domain::Provider::Tvdb
                    | engine_domain::Provider::Imdb
            ) {
                // The old match was wrong or missing: let the metadata job fetch the right one.
                tx.conn()
                    .execute(
                        "UPDATE item SET metadata_at = NULL WHERE id = ?1",
                        params![p.item.as_bytes().as_slice()],
                    )
                    .map_err(engine_db::sql::map_sql)?;
            }
        }
        for (key, value) in &plan.settings {
            misc::setting_set(tx, key, value, now)?;
        }
        for (id, title) in &plan.titles {
            tx.conn()
                .execute(
                    "UPDATE item SET title = ?2, sort_title = lower(?2) WHERE id = ?1",
                    params![id.as_bytes().as_slice(), title],
                )
                .map_err(engine_db::sql::map_sql)?;
            tx.touch_item(*id);
        }
        // First the texts, then what keeps somebody from a title: that has the last word.
        crate::own::apply(tx, &plan.own)?;
        for m in &plan.marks {
            crate::stock::write_mark(tx, m)?;
        }
        crate::doubt::written(tx, crate::plan::DOUBT, &plan.marks)?;
        for c in &plan.collections {
            let cid = match c.existing {
                Some(id) => id,
                None => {
                    let id = engine_db::ids::new_id();
                    let key = format!("collection:import:{}", c.name.to_lowercase());
                    tx.conn()
                        .execute(
                            "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, confidence, added_at, modified_at) \
                             VALUES (?1,?2,'collection',NULL,?3,?3,?4,?5,'strict',?6,?6)",
                            params![
                                id.as_bytes().as_slice(),
                                c.library.as_bytes().as_slice(),
                                key,
                                c.name,
                                c.name.to_lowercase(),
                                now
                            ],
                        )
                        .map_err(engine_db::sql::map_sql)?;
                    tx.conn()
                        .execute(
                            "INSERT INTO collection(item_id, source) VALUES (?1,'import')",
                            [id.as_bytes().as_slice()],
                        )
                        .map_err(engine_db::sql::map_sql)?;
                    let marks = crate::stock::MarkWrite {
                        item: id,
                        rating: c.rating.clone(),
                        tags: c.tags.clone(),
                        ..Default::default()
                    };
                    crate::stock::write_mark(tx, &marks)?;
                    id
                }
            };
            for item in &c.members {
                tx.conn()
                    .execute(
                        "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) \
                         VALUES (?1, ?2, (SELECT COALESCE(MAX(ord) + 1, 0) FROM collection_item WHERE collection_id = ?1))",
                        params![cid.as_bytes().as_slice(), item.as_bytes().as_slice()],
                    )
                    .map_err(engine_db::sql::map_sql)?;
            }
            tx.touch_item(cid);
        }
        crate::playlists::apply_playlists(tx, &plan.playlists, &ids, now)?;
        let by_idx: HashMap<usize, Id> = ids.iter().copied().enumerate().collect();
        crate::signins::apply(tx, &plan, &ids)?;
        for w in plan.data {
            let user = by_idx.get(&w.user).copied().unwrap_or_default();
            let here = userdata::get(tx.conn(), user, &w.data.content_key)?;
            let mut d = w.onto(here.as_ref());
            d.user_id = user;
            d.updated_at = now;
            userdata::set(tx, &d)?;
        }
        Ok(())
    })
}
