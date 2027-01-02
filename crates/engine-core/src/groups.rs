//! SyncPlay groups of the running server. The group rules live in `syncplay` (pure); this file
//! holds the table of groups, checks rights and hands the messages to the hub, which puts them on
//! the devices' sockets. The groups live in memory: a restart ends them, and an app that asks for
//! its old group then hears `GroupDoesNotExist`.

use std::collections::{HashMap, HashSet};

use engine_domain::{EngineError, Id, Result, SyncPlayAccess, User};
use serde_json::{Value, json};

use crate::syncplay::{Env, Group, Kind, Member, Out, Req};
use crate::{Core, Session};

/// Most groups at once, and most a person may have open (a broken client must not fill memory).
const MAX_GROUPS: usize = 500;
/// Most groups one person may own at once.
const MAX_PER_USER: usize = 5;
const MAX_NAME_CHARS: usize = 100;

#[derive(Default)]
pub(crate) struct Groups {
    map: HashMap<Id, Group>,
    /// device row id -> group id
    by_device: HashMap<Id, Id>,
    /// Somebody calls [`Core::syncplay_tick`] every second.
    kept: bool,
}

/// What a request needs from the library, read BEFORE the groups lock is taken, so no query runs
/// under it. A pair that is not in here counts as not allowed.
#[derive(Default)]
struct Facts {
    run: HashMap<Id, i64>,
    /// (user, item)
    allowed: HashSet<(Id, Id)>,
}

impl Env for Facts {
    fn run_time_ticks(&self, item: Id) -> Option<i64> {
        self.run.get(&item).copied()
    }

    fn may_play(&self, user: Id, item: Id) -> bool {
        self.allowed.contains(&(user, item))
    }
}

impl Core {
    fn groups(&self) -> std::sync::MutexGuard<'_, Groups> {
        self.inner.groups.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// May this person play all of it, by the same rules as every list (tags and the rating a
    /// season or series passes down)? Stops at the first title that is out of reach.
    fn may_play_all(&self, user: &User, items: &[Id]) -> bool {
        items.iter().all(|i| self.may_play(&user.policy, *i))
    }

    /// The facts for `items` and everybody in `users`, by the rights they have now.
    fn facts(&self, users: &HashSet<Id>, items: &[Id]) -> Result<Facts> {
        let items: HashSet<Id> = items.iter().copied().collect();
        let mut f = Facts::default();
        for &item in &items {
            if let Some(row) = self.r().items.by_id(item)? {
                let ms = row.runtime_ms.unwrap_or(0);
                f.run.insert(item, ms.saturating_mul(10_000));
            }
        }
        for &user in users {
            let Some(u) = self.r().users.get(user)? else {
                continue;
            };
            for &item in f.run.keys() {
                if self.may_play(&u.policy, item) {
                    f.allowed.insert((user, item));
                }
            }
        }
        Ok(f)
    }

    /// Sends under the table lock, so two requests never swap their messages (`try_send` only).
    fn deliver(&self, out: Vec<Out>) {
        for o in out {
            self.inner.hub.send_to_device(o.to, o.kind, &o.data);
        }
    }

    fn sp_member(&self, s: &Session, now: i64) -> Member {
        Member {
            session: s.device.id,
            user: s.user.id,
            user_name: s.user.name.clone(),
            ping: crate::syncplay::DEFAULT_PING_MS,
            buffering: false,
            ignore_wait: false,
            // An app without a socket hears nothing; it has as long as one that lost it.
            away: (!self.inner.hub.device_online(s.device.id)).then_some(now),
        }
    }

    fn sp_notice(&self, s: &Session, kind: &str, group: Id) {
        let data = json!({"GroupId": group, "Type": kind, "Data": ""});
        self.inner
            .hub
            .send_to_device(s.device.id, "SyncPlayGroupUpdate", &data);
    }

    /// Takes the device out of its group (if any). A group goes with its last member.
    fn sp_leave_locked(&self, g: &mut Groups, device: Id, now: i64) {
        let Some(gid) = g.by_device.remove(&device) else {
            return;
        };
        let Some(group) = g.map.get_mut(&gid) else {
            return;
        };
        let out = group.leave(&Facts::default(), device, now);
        self.deliver(out);
        if group.is_empty() {
            g.map.remove(&gid);
        }
    }

    fn sp_may_join(s: &Session) -> Result<()> {
        if s.user.policy.sync_play_access == SyncPlayAccess::None {
            return Err(EngineError::Forbidden);
        }
        Ok(())
    }

    /// `POST /SyncPlay/New`: needs `SyncPlayAccess` = `CreateAndJoinGroups`.
    pub fn syncplay_new(&self, s: &Session, name: &str) -> Result<Value> {
        if s.user.policy.sync_play_access != SyncPlayAccess::CreateAndJoinGroups {
            return Err(EngineError::Forbidden);
        }
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        if name.is_empty() {
            return Err(EngineError::invalid("GroupName", "a group needs a name"));
        }
        let now = self.now();
        let mut g = self.groups();
        // The group this device is in ends or goes on without it: it does not count.
        self.sp_leave_locked(&mut g, s.device.id, now);
        if g.map.len() >= MAX_GROUPS
            || g.map.values().filter(|x| x.owner == s.user.id).count() >= MAX_PER_USER
        {
            return Err(EngineError::Busy {
                retry_after: std::time::Duration::from_secs(30),
            });
        }
        let mut group = Group::new(engine_auth::fresh_id(), name, now);
        group.owner = s.user.id;
        let gid = group.id;
        let out = group.join(&Facts::default(), self.sp_member(s, now), now, true);
        let info = group.info(now);
        g.by_device.insert(s.device.id, gid);
        g.map.insert(gid, group);
        self.deliver(out);
        Ok(info)
    }

    /// `POST /SyncPlay/Join`. A group that does not exist, or a queue the user may not play,
    /// is answered on the socket (`GroupDoesNotExist`, `LibraryAccessDenied`), like Jellyfin.
    pub fn syncplay_join(&self, s: &Session, gid: Id) -> Result<()> {
        Self::sp_may_join(s)?;
        let now = self.now();
        // The queue may change while the rights are read: then they are read again.
        for _ in 0..5 {
            let Some(queue) = self.groups().map.get(&gid).map(Group::queue_items) else {
                self.sp_notice(s, "GroupDoesNotExist", Id::NIL);
                return Ok(());
            };
            let allowed = self.may_play_all(&s.user, &queue);
            let mut g = self.groups();
            match g.map.get(&gid) {
                Some(group) if group.queue_items() == queue => {}
                _ => continue,
            }
            if !allowed {
                break;
            }
            let facts = Facts::default();
            if g.by_device.get(&s.device.id) == Some(&gid) {
                // The connection was gone for a moment: the group sends its state again.
                if let Some(group) = g.map.get_mut(&gid) {
                    let out = group.rejoin(&facts, s.device.id, now);
                    self.deliver(out);
                }
                return Ok(());
            }
            self.sp_leave_locked(&mut g, s.device.id, now);
            if let Some(group) = g.map.get_mut(&gid) {
                let out = group.join(&facts, self.sp_member(s, now), now, false);
                g.by_device.insert(s.device.id, gid);
                self.deliver(out);
            }
            return Ok(());
        }
        self.sp_notice(s, "LibraryAccessDenied", gid);
        Ok(())
    }

    /// `POST /SyncPlay/Leave`.
    pub fn syncplay_leave(&self, s: &Session) -> Result<()> {
        let now = self.now();
        let mut g = self.groups();
        if !g.by_device.contains_key(&s.device.id) {
            return Err(EngineError::Forbidden);
        }
        self.sp_leave_locked(&mut g, s.device.id, now);
        Ok(())
    }

    /// `GET /SyncPlay/List`: the groups whose queue this user may play.
    pub fn syncplay_list(&self, s: &Session) -> Result<Vec<Value>> {
        Self::sp_may_join(s)?;
        let now = self.now();
        // Name, answer and queue are of one moment; the rights are read after the lock.
        let mut all: Vec<(String, Id, Value, Vec<Id>)> = self
            .groups()
            .map
            .values()
            .map(|g| (g.name.clone(), g.id, g.info(now), g.queue_items()))
            .collect();
        all.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        Ok(all
            .into_iter()
            .filter(|(_, _, _, queue)| self.may_play_all(&s.user, queue))
            .map(|(_, _, info, _)| info)
            .collect())
    }

    /// `GET /SyncPlay/{id}`.
    pub fn syncplay_get(&self, s: &Session, gid: Id) -> Result<Value> {
        Self::sp_may_join(s)?;
        let now = self.now();
        let (info, queue) = self
            .groups()
            .map
            .get(&gid)
            .map(|g| (g.info(now), g.queue_items()))
            .ok_or(EngineError::NotFound)?;
        if self.may_play_all(&s.user, &queue) {
            Ok(info)
        } else {
            Err(EngineError::NotFound)
        }
    }

    /// Every request of a member (`Pause`, `Seek`, `Buffering`, ...). `Forbidden` when the
    /// session is in no group (Jellyfin's `SyncPlayIsInGroup` policy).
    pub fn syncplay_request(&self, s: &Session, req: Req) -> Result<()> {
        // Only a new title needs the library: everything else works from the group alone.
        let wanted: Option<Vec<Id>> = match &req {
            Req::Play { items, .. } | Req::Queue { items, .. } => {
                if items.len() > crate::syncplay::MAX_QUEUE {
                    return Err(EngineError::invalid("ItemIds", "too many"));
                }
                Some(items.clone())
            }
            _ => None,
        };
        loop {
            let (gid, users) = self
                .sp_group_of(&self.groups(), s.device.id)
                .ok_or(EngineError::Forbidden)?;
            let facts = match &wanted {
                Some(items) => self.facts(&users, items)?,
                None => Facts::default(),
            };
            let now = self.now();
            let mut g = self.groups();
            match self.sp_group_of(&g, s.device.id) {
                // Somebody joined while the rights were read: theirs count too.
                Some((id, now_in)) if id != gid || (wanted.is_some() && now_in != users) => {
                    continue;
                }
                None => return Err(EngineError::Forbidden),
                Some(_) => {}
            }
            let group = g.map.get_mut(&gid).ok_or(EngineError::NotFound)?;
            let out = group.handle(&facts, s.device.id, req, now);
            self.deliver(out);
            return Ok(());
        }
    }

    /// The group of a device and the people in it.
    fn sp_group_of(&self, g: &Groups, device: Id) -> Option<(Id, HashSet<Id>)> {
        let gid = *g.by_device.get(&device)?;
        let group = g.map.get(&gid)?;
        Some((gid, group.members().iter().map(|m| m.user).collect()))
    }

    /// These devices signed out: they leave their groups at once.
    pub(crate) fn syncplay_devices_gone(&self, devices: &[Id]) {
        let now = self.now();
        let mut g = self.groups();
        for d in devices {
            self.sp_leave_locked(&mut g, *d, now);
        }
    }

    /// A socket of `device` closed. Without another one the device keeps its seat for a while
    /// (`syncplay::AWAY_MS`). Checked under the groups lock, so a quick reconnect is not undone by
    /// the cleanup of the old socket.
    pub fn syncplay_socket_closed(&self, device: Id) {
        let now = self.now();
        let mut g = self.groups();
        if !g.by_device.contains_key(&device) || self.inner.hub.device_online(device) {
            return;
        }
        let gid = g.by_device.get(&device).copied();
        if let Some(group) = gid.and_then(|id| g.map.get_mut(&id)) {
            let out = group.connection_lost(&Facts::default(), device, now);
            self.deliver(out);
        }
    }

    /// The rights of `user` changed, or a minute passed: who may no longer watch what the group
    /// watches, or no longer be in a group at all, is taken out of it.
    pub(crate) fn syncplay_lost_reach(&self, user: &User) {
        let mine: Vec<(Id, Vec<Id>)> = self
            .groups()
            .map
            .values()
            .flat_map(|g| {
                let mine = g.members().iter().filter(|m| m.user == user.id);
                mine.map(|m| (m.session, g.queue_items()))
            })
            .collect();
        if mine.is_empty() {
            return;
        }
        let p = &user.policy;
        let out = p.is_disabled
            || p.sync_play_access == SyncPlayAccess::None
            || (!p.is_administrator && !self.schedule_open(p));
        for (device, queue) in mine {
            if out || !self.may_still_play(user, &queue) {
                let now = self.now();
                self.sp_leave_locked(&mut self.groups(), device, now);
            }
        }
    }

    /// Like [`Core::may_play_all`], but a title that left the library meanwhile plays to its end.
    fn may_still_play(&self, user: &User, items: &[Id]) -> bool {
        user.policy.enable_media_playback
            && items.iter().all(|i| {
                matches!(self.r().items.by_id(*i), Ok(row) if row.as_ref().is_none_or(|r| r.missing_since.is_some()))
                    || self.may_play(&user.policy, *i)
            })
    }

    /// True once when a group exists and nobody calls [`Core::syncplay_tick`] yet: the caller
    /// then does, every second, until it says that no group is left.
    pub fn syncplay_needs_ticks(&self) -> bool {
        let mut g = self.groups();
        !g.map.is_empty() && !std::mem::replace(&mut g.kept, true)
    }

    /// A second passed: a group that waits too long for somebody goes on, who is back without
    /// having asked gets the group's state, and who stays away loses the seat. `false` when no
    /// group is left and the ticking ends.
    pub fn syncplay_tick(&self) -> bool {
        let now = self.now();
        let facts = Facts::default();
        let mut g = self.groups();
        let mut gone = Vec::new();
        for group in g.map.values_mut() {
            let back: Vec<Id> = group
                .members()
                .iter()
                .filter(|m| m.away.is_some() && self.inner.hub.device_online(m.session))
                .map(|m| m.session)
                .collect();
            for device in back {
                let out = group.rejoin(&facts, device, now);
                self.deliver(out);
            }
            let out = group.tick(&facts, now);
            self.deliver(out);
            gone.extend(group.given_up(now));
        }
        for device in gone {
            self.sp_leave_locked(&mut g, device, now);
        }
        g.kept = !g.map.is_empty();
        g.kept
    }

    /// The groups right now: (id, name, members, state). For tests.
    pub fn syncplay_summary(&self) -> Vec<(Id, String, usize, Kind)> {
        self.groups()
            .map
            .values()
            .map(|g| (g.id, g.name.clone(), g.members().len(), g.kind()))
            .collect()
    }
}
