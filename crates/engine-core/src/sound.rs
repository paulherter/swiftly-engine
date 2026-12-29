//! The limit of the sound conversions that run outside the transcode manager: offline copies, cue
//! sheet slices and live pipes (`Audio/{id}/universal`, Subsonic `stream`). They are cheap, so they
//! never take the place of a picture, but a person may not start any number of them either.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use engine_domain::Id;

use crate::{Core, Session};

/// The song that plays and the next one, on two devices.
pub const PER_PERSON: usize = 4;
pub const IN_ALL: usize = 8;

/// Running sound conversions per person.
#[derive(Default)]
pub struct SoundSlots(Mutex<HashMap<Id, usize>>);

/// One running sound conversion; the place is free again when this is dropped.
pub struct SoundSlot {
    slots: Arc<SoundSlots>,
    user: Id,
}

impl SoundSlots {
    /// A place for `user`, or `None` when the person or the server has too many running.
    pub fn take(self: &Arc<Self>, user: Id) -> Option<SoundSlot> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mine = m.get(&user).copied().unwrap_or(0);
        if mine >= PER_PERSON || m.values().sum::<usize>() >= IN_ALL {
            return None;
        }
        m.insert(user, mine + 1);
        Some(SoundSlot {
            slots: Arc::clone(self),
            user,
        })
    }

    pub fn running(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .sum()
    }
}

impl Drop for SoundSlot {
    fn drop(&mut self) {
        let mut m = self.slots.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.user) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.user);
            }
        }
    }
}

impl Core {
    /// A place for one more sound conversion of this person (`None`: ask again a little later).
    pub fn sound_slot(&self, s: &Session) -> Option<SoundSlot> {
        self.inner.sound_slots.take(s.user.id)
    }

    /// How many sound conversions run outside the transcode manager.
    pub fn sound_jobs(&self) -> usize {
        self.inner.sound_slots.running()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_person_and_the_server_have_a_limit_and_a_dropped_slot_is_free_again() {
        let s = Arc::new(SoundSlots::default());
        let id = |n: u8| Id::from_bytes([n; 16]);
        let mut a: Vec<_> = (0..PER_PERSON).map(|_| s.take(id(1)).unwrap()).collect();
        assert!(s.take(id(1)).is_none(), "the person's limit");
        let b: Vec<_> = (0..IN_ALL - PER_PERSON)
            .map(|_| s.take(id(2)).unwrap())
            .collect();
        assert!(s.take(id(3)).is_none(), "the server's limit");
        a.pop();
        assert!(s.take(id(3)).is_some());
        drop((a, b));
        assert_eq!(s.running(), 0);
    }
}
