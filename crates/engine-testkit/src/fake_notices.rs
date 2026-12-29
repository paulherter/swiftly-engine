//! An in-memory `NoticeRepo` with the same rules as `engine-db` (own rows only, the id only
//! grows, a request state is announced once to a person, all-or-nothing `mark_read`).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use engine_domain::notice::{
    DEVICES_PER_PERSON, DevicePush, NewNotice, Notice, NoticeDevice, NoticePref, NoticeRepo,
    PUSH_GRACE_MS, PUSH_HOLD_MAX_MS, PushJob, title_key,
};
use engine_domain::{EngineError, Id, NotifyEvent, Result, still_waits};

#[derive(Default)]
struct State {
    next: i64,
    notices: Vec<Notice>,
    prefs: Vec<(Id, NoticePref)>,
    devices: Vec<NoticeDevice>,
    pushes: Vec<Push>,
    held: Vec<(Id, i64)>,
    withheld: BTreeSet<(Id, i64)>,
}

struct Push {
    notice: i64,
    device: Id,
    created_at: i64,
    next_at: i64,
    attempt: u32,
    envelope: Option<String>,
}

impl State {
    /// Like the foreign key: what waits for a removed device goes with it.
    fn sweep(&mut self) {
        let State {
            devices,
            pushes,
            withheld,
            ..
        } = self;
        withheld.retain(|w| devices.iter().any(|d| d.id == w.0));
        pushes.retain(|p| devices.iter().any(|d| d.id == p.device));
    }

    fn own(&mut self, user: Id, id: Id) -> Result<&mut NoticeDevice> {
        self.devices
            .iter_mut()
            .find(|d| d.id == id && d.user_id == user)
            .ok_or(EngineError::NotFound)
    }

    /// Due at once, but not before an open app had its moment.
    fn due_soon(&mut self, device: Option<Id>, now: i64) {
        for p in &mut self.pushes {
            if device.is_none_or(|d| d == p.device) {
                p.next_at = p.next_at.min(now.max(p.created_at + PUSH_GRACE_MS));
            }
        }
    }

    fn seal_again(&mut self, device: Id) {
        for p in self.pushes.iter_mut().filter(|p| p.device == device) {
            p.envelope = None;
        }
    }
}

/// Cheap to clone; clones share the rows.
#[derive(Clone, Default)]
pub struct FakeNotices {
    s: Arc<Mutex<State>>,
}

impl FakeNotices {
    pub fn new() -> Self {
        Self::default()
    }

    fn st(&self) -> MutexGuard<'_, State> {
        self.s.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every row of every user (tests assert who got one).
    pub fn all(&self) -> Vec<Notice> {
        self.st().notices.clone()
    }

    /// What waits for the relay: (notice, device, failed attempts, next time).
    pub fn pushes(&self) -> Vec<(i64, Id, u32, i64)> {
        let s = self.st();
        s.pushes
            .iter()
            .map(|p| (p.notice, p.device, p.attempt, p.next_at))
            .collect()
    }
}

/// Taken out of the list by the person: read below zero, as in the database.
fn removed(n: &Notice) -> bool {
    n.read_at.is_some_and(|t| t < 0)
}

impl NoticeRepo for FakeNotices {
    fn insert(&self, n: &NewNotice) -> Result<Option<Notice>> {
        let mut s = self.st();
        if let Some(r) = n.request_id
            && s.notices
                .iter()
                .any(|x| x.user_id == n.user_id && x.event == n.event && x.request_id == Some(r))
        {
            return Ok(None);
        }
        s.next += 1;
        let row = Notice {
            id: s.next,
            user_id: n.user_id,
            event: n.event,
            item_id: n.item_id,
            request_id: n.request_id,
            issue_id: n.issue_id,
            title_key: title_key(n.event),
            args: n.args.clone(),
            created_at: n.created_at,
            read_at: None,
        };
        s.notices.push(row.clone());
        Ok(Some(row))
    }

    fn list_before(&self, user: Id, before: i64, limit: u32) -> Result<Vec<Notice>> {
        let s = self.st();
        Ok(s.notices
            .iter()
            .rev()
            .filter(|n| n.user_id == user && n.id < before && !removed(n))
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn list_after(&self, user: Id, after: i64, limit: u32) -> Result<Vec<Notice>> {
        let s = self.st();
        Ok(s.notices
            .iter()
            .filter(|n| n.user_id == user && n.id > after && !removed(n))
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn unread_count(&self, user: Id) -> Result<u32> {
        let s = self.st();
        let n = s
            .notices
            .iter()
            .filter(|n| n.user_id == user && n.read_at.is_none())
            .count();
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    fn unread(&self, user: Id) -> Result<Vec<Notice>> {
        let s = self.st();
        Ok(s.notices
            .iter()
            .filter(|n| n.user_id == user && n.read_at.is_none())
            .cloned()
            .collect())
    }

    fn mark_read(&self, user: Id, ids: &[i64], at: i64) -> Result<()> {
        let mut s = self.st();
        if ids
            .iter()
            .any(|i| !s.notices.iter().any(|n| n.id == *i && n.user_id == user))
        {
            return Err(EngineError::NotFound);
        }
        for n in s
            .notices
            .iter_mut()
            .filter(|n| n.user_id == user && ids.contains(&n.id) && n.read_at.is_none())
        {
            n.read_at = Some(at);
        }
        Ok(())
    }

    fn remove(&self, user: Id, ids: &[i64], at: i64) -> Result<()> {
        let mut s = self.st();
        if ids
            .iter()
            .any(|i| !s.notices.iter().any(|n| n.id == *i && n.user_id == user))
        {
            return Err(EngineError::NotFound);
        }
        for n in s
            .notices
            .iter_mut()
            .filter(|n| n.user_id == user && ids.contains(&n.id) && !removed(n))
        {
            n.read_at = Some(-at.max(1));
        }
        Ok(())
    }

    fn mark_all_read(&self, user: Id, at: i64) -> Result<u32> {
        let mut s = self.st();
        let mut c = 0;
        for n in s
            .notices
            .iter_mut()
            .filter(|n| n.user_id == user && n.read_at.is_none())
        {
            n.read_at = Some(at);
            c += 1;
        }
        Ok(c)
    }

    fn prune_before(&self, before: i64) -> Result<u32> {
        let mut s = self.st();
        let n = s.notices.len();
        s.notices.retain(|x| x.created_at >= before);
        Ok(u32::try_from(n - s.notices.len()).unwrap_or(u32::MAX))
    }

    fn prefs(&self, user: Id) -> Result<Vec<NoticePref>> {
        Ok(self
            .st()
            .prefs
            .iter()
            .filter(|(u, _)| *u == user)
            .map(|(_, p)| *p)
            .collect())
    }

    fn set_prefs(&self, user: Id, prefs: &[NoticePref]) -> Result<()> {
        let mut s = self.st();
        for p in prefs {
            s.prefs.retain(|(u, x)| !(*u == user && x.event == p.event));
            s.prefs.push((user, *p));
        }
        Ok(())
    }

    fn add_device(&self, d: &NoticeDevice) -> Result<()> {
        let mut s = self.st();
        s.devices
            .retain(|x| d.session_id.is_none() || x.session_id != d.session_id);
        let mut own: Vec<_> = s
            .devices
            .iter()
            .filter(|x| x.user_id == d.user_id)
            .map(|x| (std::cmp::Reverse(x.last_seen_at), x.id))
            .collect();
        own.sort_unstable();
        let old = own.split_off(own.len().min(DEVICES_PER_PERSON as usize - 1));
        s.devices.retain(|x| !old.iter().any(|(_, id)| *id == x.id));
        s.devices.push(d.clone());
        s.sweep();
        Ok(())
    }

    fn devices(&self, user: Id) -> Result<Vec<NoticeDevice>> {
        Ok(self
            .st()
            .devices
            .iter()
            .filter(|d| d.user_id == user)
            .cloned()
            .collect())
    }

    fn delete_device(&self, user: Id, id: Id) -> Result<()> {
        let mut s = self.st();
        let n = s.devices.len();
        s.devices.retain(|d| !(d.id == id && d.user_id == user));
        if s.devices.len() == n {
            return Err(EngineError::NotFound);
        }
        s.sweep();
        Ok(())
    }

    fn device_by_token(&self, token_hash: &str) -> Result<Option<NoticeDevice>> {
        Ok(self
            .st()
            .devices
            .iter()
            .find(|d| d.token_hash == token_hash)
            .cloned())
    }

    fn touch_device(&self, id: Id, at: i64) -> Result<()> {
        if let Some(d) = self.st().devices.iter_mut().find(|d| d.id == id) {
            d.last_seen_at = at;
        }
        Ok(())
    }

    fn device_by_session(&self, session: Id) -> Result<Option<NoticeDevice>> {
        let s = self.st();
        Ok(s.devices
            .iter()
            .find(|d| d.session_id == Some(session))
            .cloned())
    }

    /// The fake knows no sign-ins: only the row's own time counts.
    fn prune_devices_before(&self, before: i64) -> Result<u32> {
        let mut s = self.st();
        let n = s.devices.len();
        s.devices.retain(|d| d.last_seen_at >= before);
        s.sweep();
        Ok((n - s.devices.len()) as u32)
    }

    fn set_device_lang(&self, user: Id, id: Id, lang: Option<&str>) -> Result<()> {
        let mut s = self.st();
        s.own(user, id)?.lang = lang.map(str::to_owned);
        s.seal_again(id);
        Ok(())
    }

    fn set_device_push(&self, user: Id, id: Id, push: Option<&DevicePush>) -> Result<()> {
        let mut s = self.st();
        let d = s.own(user, id)?;
        let before = d.push.take().map(|p| p.handle);
        d.push = push.cloned();
        if let Some(p) = push.filter(|p| before.as_ref() != Some(&p.handle)) {
            s.held.retain(|h| h.0 != id);
            s.due_soon(Some(id), p.set_at);
        }
        if push.is_none() {
            s.pushes.retain(|p| p.device != id);
        }
        s.seal_again(id);
        Ok(())
    }

    fn forget_device_push(&self, id: Id, handle: &str) -> Result<()> {
        let mut s = self.st();
        let hit = s
            .devices
            .iter_mut()
            .find(|d| d.id == id && d.push.as_ref().is_some_and(|p| p.handle == handle));
        if let Some(d) = hit {
            d.push = None;
            s.pushes.retain(|p| p.device != id);
        }
        Ok(())
    }

    fn ack_device(&self, device: Id, id: i64, at: i64) -> Result<bool> {
        let mut s = self.st();
        let State {
            notices,
            devices,
            pushes,
            withheld,
            ..
        } = &mut *s;
        let Some(d) = devices.iter_mut().find(|d| d.id == device) else {
            return Ok(false);
        };
        if !notices.iter().any(|n| n.id == id && n.user_id == d.user_id) {
            return Ok(false);
        }
        if d.delivered_upto < id {
            d.delivered_upto = id;
            d.delivered_at = Some(at);
        }
        pushes.retain(|p| p.device != device || p.notice != id);
        withheld.remove(&(device, id));
        Ok(true)
    }

    fn ack_read(&self, device: Id, ids: &[i64], at: i64) -> Result<()> {
        for id in ids {
            self.ack_device(device, *id, at)?;
        }
        Ok(())
    }

    fn withhold(&self, device: Id, ids: &[i64]) -> Result<()> {
        let mut s = self.st();
        let State {
            devices,
            notices,
            withheld,
            ..
        } = &mut *s;
        if let Some(d) = devices.iter().find(|d| d.id == device) {
            let own = |id: &&i64| {
                notices
                    .iter()
                    .any(|n| n.id == **id && n.user_id == d.user_id)
            };
            withheld.extend(ids.iter().filter(own).map(|id| (device, *id)));
        }
        Ok(())
    }

    fn withheld(&self, device: Id) -> Result<Vec<Notice>> {
        let s = self.st();
        Ok(s.notices
            .iter()
            .filter(|n| n.read_at.is_none() && s.withheld.contains(&(device, n.id)))
            .cloned()
            .collect())
    }

    fn times(&self, user: Id, event: NotifyEvent, since: i64, now: i64) -> Result<Vec<i64>> {
        let s = self.st();
        let mut at: Vec<i64> = s
            .notices
            .iter()
            .filter(|n| n.user_id == user && n.event == event)
            .map(|n| n.created_at)
            .filter(|t| (since..=now).contains(t))
            .collect();
        at.sort_unstable();
        Ok(at)
    }

    fn forget_holds(&self, now: i64) -> Result<()> {
        let mut s = self.st();
        s.held.clear();
        for p in &mut s.pushes {
            p.attempt = 0;
        }
        s.due_soon(None, now);
        Ok(())
    }

    fn queue_push(&self, user: Id, notice: i64, now: i64, next_at: i64) -> Result<u32> {
        let mut s = self.st();
        let to: Vec<Id> = s
            .devices
            .iter()
            .filter(|d| d.user_id == user && d.push.is_some())
            .map(|d| d.id)
            .filter(|id| {
                !s.pushes
                    .iter()
                    .any(|p| p.notice == notice && p.device == *id)
            })
            .collect();
        for device in &to {
            let held = s
                .held
                .iter()
                .rfind(|(d, _)| d == device)
                .map(|h| h.1)
                .filter(|until| *until <= now + PUSH_HOLD_MAX_MS)
                .unwrap_or(0);
            s.pushes.push(Push {
                notice,
                device: *device,
                created_at: now,
                next_at: next_at.max(held),
                attempt: 0,
                envelope: None,
            });
        }
        s.pushes.sort_by_key(|p| (p.notice, p.device));
        Ok(to.len() as u32)
    }

    fn due_pushes(&self, now: i64, after: Option<(i64, Id)>, limit: u32) -> Result<Vec<(i64, Id)>> {
        let s = self.st();
        Ok(s.pushes
            .iter()
            .filter(|p| {
                !still_waits(p.next_at, now, PUSH_HOLD_MAX_MS)
                    && after.is_none_or(|a| (p.notice, p.device) > a)
            })
            .take(limit as usize)
            .map(|p| (p.notice, p.device))
            .collect())
    }

    fn push_job(&self, notice: i64, device: Id) -> Result<Option<PushJob>> {
        let s = self.st();
        let p = s
            .pushes
            .iter()
            .find(|p| p.notice == notice && p.device == device);
        let n = s.notices.iter().find(|n| n.id == notice);
        let d = s.devices.iter().find(|d| d.id == device);
        Ok(match (p, n, d) {
            (Some(p), Some(n), Some(d)) => Some(PushJob {
                notice: n.clone(),
                device: d.clone(),
                attempt: p.attempt,
                envelope: p.envelope.clone(),
            }),
            _ => None,
        })
    }

    fn next_push_after(&self, now: i64) -> Result<Option<i64>> {
        let s = self.st();
        Ok(s.pushes
            .iter()
            .map(|p| p.next_at)
            .filter(|t| *t > now)
            .min())
    }

    fn save_push_envelope(&self, notice: i64, to: &NoticeDevice, envelope: &str) -> Result<bool> {
        let mut s = self.st();
        let same = s
            .devices
            .iter()
            .any(|d| d.id == to.id && (&d.push, &d.lang) == (&to.push, &to.lang));
        let row = s
            .pushes
            .iter_mut()
            .find(|p| same && p.notice == notice && p.device == to.id);
        Ok(row
            .map(|p| p.envelope = Some(envelope.to_owned()))
            .is_some())
    }

    fn retry_push(&self, notice: i64, device: Id, attempt: u32, next_at: i64) -> Result<()> {
        let mut s = self.st();
        for p in s.pushes.iter_mut() {
            if p.notice == notice && p.device == device {
                (p.attempt, p.next_at) = (attempt, next_at);
            }
        }
        Ok(())
    }

    fn hold_pushes(&self, device: Id, until: i64) -> Result<()> {
        let mut s = self.st();
        s.held.push((device, until));
        for p in s.pushes.iter_mut().filter(|p| p.device == device) {
            p.next_at = p.next_at.max(until);
        }
        Ok(())
    }

    fn drop_push(&self, notice: i64, device: Id) -> Result<()> {
        let mut s = self.st();
        s.pushes
            .retain(|p| !(p.notice == notice && p.device == device));
        Ok(())
    }

    fn drop_pushes_before(&self, before: i64) -> Result<u32> {
        let mut s = self.st();
        let n = s.pushes.len();
        s.pushes.retain(|p| p.created_at >= before);
        Ok((n - s.pushes.len()) as u32)
    }
}
