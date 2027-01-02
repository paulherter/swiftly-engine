//! Playlists from another server (PL-1): a source playlist becomes an engine playlist of its owner,
//! holding the engine items its members matched, in the source's order. Idempotent: a person's
//! playlist is never written twice. Members without a match are counted, not made up.

use std::collections::{HashMap, HashSet};

use engine_db::repo::playlist;
use engine_domain::{Id, NewEntry, Playlist, PlaylistMedia, Result};

use crate::matcher::{EIndex, Matches};
use crate::plan::Plan;
use crate::report::PlaylistsReport;
use crate::source::SrcDb;

/// A playlist to create: whose it is (index into `Plan::users`), its name and its engine items.
pub struct PlaylistWrite {
    pub owner: usize,
    pub name: String,
    pub items: Vec<(Id, String)>,
    /// A list of music tracks.
    pub audio: bool,
}

/// Plans the playlists. `user_idx` maps a source user id to its place in `plan.users`.
pub fn plan_playlists(
    jf: &SrcDb,
    ix: &EIndex,
    m: &Matches,
    user_idx: &HashMap<Id, usize>,
    path_maps: &[(String, String)],
    plan: &mut Plan,
) {
    if jf.playlists.is_empty() {
        return;
    }
    let by_id: HashMap<Id, String> = ix
        .items
        .iter()
        .map(|i| (i.id, i.content_key.clone()))
        .chain(ix.tracks.iter().map(|t| (t.id, t.content_key.clone())))
        .collect();
    let tracks = crate::matcher::match_tracks(jf, ix, path_maps);
    // A playlist whose owner is unknown goes to the first administrator.
    let fallback = plan
        .users
        .iter()
        .position(|u| u.new.as_ref().is_some_and(|n| n.policy.is_administrator))
        .or(if plan.users.is_empty() { None } else { Some(0) });
    let mut seen: HashSet<(usize, String)> = HashSet::new();
    let mut rep = PlaylistsReport::default();
    for pl in &jf.playlists {
        rep.in_source += 1;
        let Some(owner) = pl
            .owner
            .and_then(|o| user_idx.get(&o).copied())
            .or(fallback)
        else {
            rep.skipped_empty += 1;
            continue;
        };
        let plain = pl.name.trim();
        // A second list of the same name is another list: it gets a number. An empty one counts too, it
        // may have titles next time.
        let mut name = plain.to_owned();
        let mut n = 1;
        while !seen.insert((owner, name.to_lowercase())) {
            n += 1;
            name = format!("{plain} ({n})");
        }
        let mut items: Vec<(Id, String)> = Vec::new();
        for src in &pl.members {
            let hit = if pl.audio {
                tracks.get(src)
            } else {
                m.map.get(src).map(|(e, _)| e)
            };
            match hit.and_then(|e| by_id.get(e).map(|k| (*e, k.clone()))) {
                Some(x) => items.push(x),
                None => rep.members_unmatched += 1,
            }
        }
        if items.is_empty() || plain.is_empty() {
            rep.skipped_empty += 1;
            // Somebody with a limit is not told about the titles they may not see.
            let limited = pl.owner.is_some_and(|o| jf.seen_by.contains_key(&o));
            if limited || !pl.members.is_empty() {
                if jf.public_playlists.contains(&pl.id) {
                    plan.report.without_titles("playlist", plain);
                } else {
                    rep.private_empty += 1;
                    plan.report.unmatched_total += 1;
                }
            }
            continue;
        }
        rep.shared += u32::from(jf.shared_playlists.contains(&pl.id));
        let owner_id = plan.users[owner].existing;
        let audio = pl.audio;
        let key = name.to_lowercase();
        if owner_id.is_some_and(|o| ix.playlists.contains(&(o, key))) {
            rep.existing += 1;
            continue;
        }
        rep.created += 1;
        rep.members_added += u32::try_from(items.len()).unwrap_or(u32::MAX);
        plan.playlists.push(PlaylistWrite {
            owner,
            name,
            items,
            audio,
        });
    }
    plan.report.playlists = rep;
}

/// Writes the planned playlists; `users[i]` is the engine id of `plan.users[i]`.
pub fn apply_playlists(
    tx: &mut engine_db::sync::Tx<'_>,
    list: &[PlaylistWrite],
    users: &[Id],
    now: i64,
) -> Result<()> {
    for w in list {
        let Some(owner) = users.get(w.owner).copied() else {
            continue;
        };
        let media = if w.audio {
            PlaylistMedia::Audio
        } else {
            PlaylistMedia::Video
        };
        let p = Playlist {
            id: engine_db::ids::new_id(),
            owner,
            name: w.name.clone(),
            media,
            created_at: now,
            updated_at: now,
            entry_count: 0,
            rule: None,
        };
        let entries: Vec<NewEntry> = w
            .items
            .iter()
            .map(|(item, key)| NewEntry {
                item: *item,
                content_key: key.clone(),
            })
            .collect();
        playlist::create(tx, &p, &entries)?;
    }
    Ok(())
}
