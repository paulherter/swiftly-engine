//! Who is signed in on the old Jellyfin stays signed in here: its sign-ins and the keys of other programs
//! (Seerr, Radarr, Jellystat) keep working. Like our own, only their hash is stored.
//!
//! Never brought back: a sign-in or a key that an earlier import saw already, taken over or not. Whoever was
//! signed out here in between, or whose key was revoked, stays out.

use std::collections::{BTreeSet, HashMap, HashSet};

use engine_db::Store;
use engine_db::repo::{apikey, device, misc};
use engine_db::sync::Tx;
use engine_domain::{ApiKey, Device, Id, Result};
use rusqlite::Connection;

use crate::jellyfin::{guid, has_table, sql};
use crate::plan::Plan;
use crate::source::{SrcDb, SrcKey, SrcSignIn};
use crate::time::parse_ms;

/// The hashes imports have seen, by its key among the settings.
const TAKEN: &str = "import.signins";
/// The app name of our own web interface: it does not remember a server by its id.
const OWN_WEB: &str = "Swiftly Web";

/// A sign-in to write; `user` is the index into `Plan::users`.
pub struct SignInWrite {
    pub user: usize,
    pub there: SrcSignIn,
}

/// `Devices` and `ApiKeys` of a `jellyfin.db`. Older layouts without them just have none.
pub(crate) fn read(c: &Connection, db: &mut SrcDb) -> Result<()> {
    if has_table(c, "Devices") {
        let mut st = c
            .prepare(
                "SELECT UserId, AccessToken, AppName, AppVersion, DeviceName, DeviceId, DateCreated, DateLastActivity \
                 FROM Devices ORDER BY DateLastActivity DESC",
            )
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                let t = |i: usize| r.get::<_, String>(i);
                Ok((t(0)?, t(1)?, t(2)?, t(3)?, t(4)?, t(5)?, t(6)?, t(7)?))
            })
            .map_err(sql)?;
        for row in rows {
            let (user, token, app, version, name, device, created, seen) = row.map_err(sql)?;
            let (Some(user), Some(seen)) = (guid(&user), parse_ms(&seen)) else {
                continue;
            };
            if let Some(hash) = hashed(&token) {
                db.sign_ins.push(SrcSignIn {
                    user,
                    hash,
                    app,
                    version,
                    name,
                    device,
                    created_ms: parse_ms(&created).unwrap_or(seen),
                    seen_ms: seen,
                });
            }
        }
    }
    if has_table(c, "ApiKeys") {
        let mut st = c
            .prepare("SELECT Name, AccessToken FROM ApiKeys ORDER BY Id")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (name, token) = row.map_err(sql)?;
            db.keys.extend(key(&name, &token));
        }
    }
    Ok(())
}

/// A key of the old server, or `None` for something that is no Jellyfin token.
pub(crate) fn key(name: &str, token: &str) -> Option<SrcKey> {
    let hash = hashed(token)?;
    let name = match name.trim() {
        "" => "Jellyfin",
        n => n,
    };
    Some(SrcKey {
        name: name.to_owned(),
        hash,
    })
}

/// Jellyfin's tokens are GUIDs without dashes: 128 random bits. Anything shorter could be guessed.
fn hashed(token: &str) -> Option<String> {
    let t = token.trim();
    let real = t.len() >= 32 && t.len() <= 256 && t.bytes().all(|b| b.is_ascii_hexdigit());
    real.then(|| engine_auth::token::hash_token(t))
}

/// What the store knows already.
struct Here {
    now: i64,
    /// `None`: no import has noted any.
    taken: Option<BTreeSet<String>>,
    devices: Vec<Device>,
    keys: HashSet<String>,
}

/// Fills `plan.sign_ins`, `plan.keys` and `plan.server_id`. Runs after the people are planned: one entry of
/// `plan.users` per person of the source, in the same order.
pub(crate) fn plan(store: &Store, plan: &mut Plan, jf: &SrcDb, now: i64) -> Result<()> {
    let here = store.db().read_blocking(|c| {
        let taken = misc::setting_get(c, TAKEN)?;
        Ok(Here {
            now,
            taken: taken.and_then(|v| serde_json::from_value(v).ok()),
            devices: device::list_seen_since(c, 0)?,
            keys: apikey::list(c)?.into_iter().map(|k| k.key_hash).collect(),
        })
    })?;
    // An import of before this note brought these people, and nobody knows who was signed out since.
    let settled: HashSet<Id> = match here.taken {
        Some(_) => HashSet::new(),
        None => store.db().read_blocking(|c| {
            let mut out = HashSet::new();
            for id in plan.users.iter().filter_map(|u| u.existing) {
                if !engine_db::repo::user::aliases(c, id)?.is_empty() {
                    out.insert(id);
                }
            }
            Ok(out)
        })?,
    };
    let mut taken = here.taken.unwrap_or_default();
    let admins: HashSet<Id> = store
        .db()
        .read_blocking(engine_db::repo::user::list)?
        .into_iter()
        .filter(|u| u.policy.is_administrator)
        .map(|u| u.id)
        .collect();
    let people: HashMap<Id, usize> = jf
        .users
        .iter()
        .enumerate()
        .map(|(i, u)| (u.id, i))
        .collect();
    let known: HashSet<&str> = here.devices.iter().map(|d| d.token_hash.as_str()).collect();
    let mut seen: HashSet<(usize, &str)> = HashSet::new();
    for s in &jf.sign_ins {
        let Some(&user) = people.get(&s.user) else {
            continue;
        };
        let u = &plan.users[user];
        // An administrator's account here opens only for somebody who was one there.
        let may_admin = jf.users[user].is_admin();
        // Shut out over there: what is left of their sign-ins opens nothing here.
        if jf.users[user].is_disabled() || u.existing.is_some_and(|id| settled.contains(&id)) {
            continue;
        }
        if u.existing.is_some_and(|id| admins.contains(&id)) && !may_admin {
            continue;
        }
        let signed_in_here = here
            .devices
            .iter()
            .any(|d| Some(d.user_id) == u.existing && d.device_id == s.device);
        let old = s.seen_ms < here.now - device::TOKEN_IDLE_MS;
        // Newest first: a device that signed in twice brings its last sign-in.
        if old
            || signed_in_here
            || taken.contains(&s.hash)
            || known.contains(s.hash.as_str())
            || !seen.insert((user, s.device.as_str()))
        {
            continue;
        }
        plan.sign_ins.push(SignInWrite {
            user,
            there: s.clone(),
        });
    }
    plan.keys = jf
        .keys
        .iter()
        .filter(|k| !taken.contains(&k.hash) && !here.keys.contains(&k.hash))
        .cloned()
        .collect();
    let hashes = jf.sign_ins.iter().map(|s| &s.hash);
    taken.extend(hashes.chain(jf.keys.iter().map(|k| &k.hash)).cloned());
    plan.settings.push((TAKEN, serde_json::json!(taken)));
    if jf.carries_id && here.devices.iter().all(|d| d.app == OWN_WEB) {
        plan.server_id = jf.server_id.as_deref().and_then(|t| Id::from_hex(t).ok());
    }
    let n = |l: usize| u32::try_from(l).unwrap_or(u32::MAX);
    plan.report.devices = n(plan.sign_ins.len());
    plan.report.keys = n(plan.keys.len());
    plan.report.same_server = plan.server_id.is_some();
    Ok(())
}

/// Writes them, `ids` are the accounts of `plan.users`.
pub(crate) fn apply(tx: &mut Tx<'_>, plan: &Plan, ids: &[Id]) -> Result<()> {
    let now = tx.now();
    if let Some(id) = plan.server_id {
        misc::setting_set(
            tx,
            "server_id",
            &serde_json::Value::String(id.to_string()),
            now,
        )?;
    }
    for s in &plan.sign_ins {
        let t = &s.there;
        device::replace_on_login(
            tx,
            &Device {
                id: engine_db::ids::new_id(),
                user_id: ids[s.user],
                device_id: t.device.clone(),
                name: t.name.clone(),
                app: t.app.clone(),
                app_version: t.version.clone(),
                token_hash: t.hash.clone(),
                created_at: t.created_ms,
                last_seen_at: t.seen_ms.min(now),
                last_ip: None,
                pin_login: false,
            },
        )?;
    }
    for k in &plan.keys {
        apikey::create(
            tx,
            &ApiKey {
                id: engine_db::ids::new_id(),
                name: k.name.clone(),
                key_hash: k.hash.clone(),
                created_at: now,
                last_used_at: None,
            },
        )?;
    }
    Ok(())
}
