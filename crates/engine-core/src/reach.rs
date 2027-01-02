//! What is already running ends with the right to it. A request asks for its rights when it comes;
//! a socket, a film in one long request, a raw channel and a conversion run on without asking.
//! They are looked at again when the person's rights change and once a minute (the clock).

use engine_domain::{Id, User};
use engine_hub::{CLOSE_REVOKED, Close, Media, Stream, StreamSlot};

use crate::livetv::LiveSource;
use crate::{Core, Session};

impl Core {
    /// Registers an answer that sends `item` to this person; the body ends when the slot says so.
    pub fn running_item(&self, s: &Session, item: Id) -> StreamSlot {
        self.inner
            .hub
            .open_stream(s.user.id, s.device.id, Media::Item(item))
    }

    /// Registers an answer that sends a channel as it comes.
    pub fn running_channel(&self, src: &LiveSource) -> Option<StreamSlot> {
        let (user, device) = src.viewer?;
        Some(self.inner.hub.open_stream(user, device, Media::Live))
    }

    /// Ends every running answer to this person but those of the device `keep`: also of music apps,
    /// which sign in with every call and stand in no device list. An API key keeps its own.
    pub(crate) fn end_other_streams(&self, user: Id, keep: Option<Id>) {
        let keys = self.r().api_keys.list().unwrap_or_default();
        self.inner.hub.end_streams(|x| {
            x.user == user && Some(x.device) != keep && !keys.iter().any(|k| k.id == x.device)
        });
    }

    /// Everybody with hours or with something running.
    pub(crate) fn sweep_reach(&self) {
        let users = match self.r().users.list() {
            Ok(u) => u,
            Err(e) => {
                tracing::warn!(error = %e, "the hours were not checked");
                return;
            }
        };
        for u in users {
            self.end_lost_reach(&u);
        }
    }

    /// Ends what `user` may no longer have, by the rights in `user` and the clock.
    pub(crate) fn end_lost_reach(&self, user: &User) {
        let p = &user.policy;
        let hub = &self.inner.hub;
        let open = self.schedule_open(p);
        // The same people `authorize_request` turns away.
        if !open && !p.is_administrator {
            hub.close_user(
                user.id,
                Close {
                    code: CLOSE_REVOKED,
                    reason: "not allowed at this time",
                },
            );
        }
        if !p.enable_media_playback || (!open && !p.is_administrator) {
            self.kill_transcodes(user.id);
        }
        self.syncplay_lost_reach(user);
        let running = hub.streams(user.id);
        if running.is_empty() {
            return;
        }
        let keys: Vec<Id> = if open {
            Vec::new()
        } else {
            // An API key has no hours.
            let keys = self.r().api_keys.list().unwrap_or_default();
            keys.into_iter().map(|k| k.id).collect()
        };
        let s = Session::of_user(user.clone());
        let lost = |x: &Stream| {
            p.is_disabled
                || !p.enable_media_playback
                || (!open && !keys.contains(&x.device))
                || match x.media {
                    Media::Live => !self.livetv_channels_allowed(&s),
                    // A title that left the library meanwhile plays to its end.
                    Media::Item(id) => {
                        matches!(self.r().items.by_id(id), Ok(Some(row))
                            if row.missing_since.is_none() && !self.visible(&s, &row))
                    }
                }
        };
        let lost: Vec<u64> = running.iter().filter(|x| lost(x)).map(|x| x.id).collect();
        if !lost.is_empty() {
            hub.end_streams(|x| lost.contains(&x.id));
        }
    }
}
