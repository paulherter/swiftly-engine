//! Remote control of other sessions: checks the rights and hands the messages to the hub, which
//! puts them on the devices' sockets.

use engine_domain::{EngineError, Id, Policy, Result};
use serde_json::{Value, json};

use crate::{Core, Session};

/// Devices `/Sessions` lists (seen within this time) can be remote controlled.
const CONTROLLABLE_MS: i64 = 60 * 60_000;

impl Core {
    /// May a person with this policy play the item? The same rules as every list: tags and the
    /// rating a season or series passes down.
    pub(crate) fn may_play(&self, policy: &Policy, item: Id) -> bool {
        policy.enable_media_playback
            && matches!(self.r().items.by_id(item), Ok(Some(row))
            if row.missing_since.is_none()
                && (!policy.is_limited() || policy.tags_allow(&self.inherited_tags(&row)))
                && policy.can_see_inherited(&row, || {
                    engine_domain::inherited_rating(&row, |id| self.r().items.by_id(id).ok().flatten())
                }))
    }

    /// The device a session may control: its own user's, or any for an administrator. An
    /// unknown or foreign device is `NotFound` (no hint that it exists).
    pub fn remote_target(&self, s: &Session, id: Id) -> Result<engine_domain::Device> {
        let since = self.now() - CONTROLLABLE_MS;
        let admin = s.is_admin();
        self.r()
            .devices
            .list_seen_since(since)?
            .into_iter()
            .find(|d| d.id == id && (admin || d.user_id == s.user.id))
            .ok_or(EngineError::NotFound)
    }

    /// Sends one Jellyfin socket message (`Play`, `Playstate`, `GeneralCommand`) to a device the
    /// session may control. `items` are checked against the TARGET user's rights. Returns how
    /// many sockets of the device got it (0 = the device is not connected).
    pub fn remote_send(
        &self,
        s: &Session,
        target: Id,
        kind: &str,
        data: &Value,
        items: &[Id],
    ) -> Result<usize> {
        let dev = self.remote_target(s, target)?;
        if !items.is_empty() {
            let policy = if dev.user_id == s.user.id {
                s.user.policy.clone()
            } else {
                self.r()
                    .users
                    .get(dev.user_id)?
                    .ok_or(EngineError::NotFound)?
                    .policy
            };
            if items.len() > 500 || !items.iter().all(|i| self.may_play(&policy, *i)) {
                return Err(EngineError::invalid("ItemIds", "not allowed to play media"));
            }
        }
        Ok(self.inner.hub.send_to_device(dev.id, kind, data))
    }
}

/// Jellyfin's `GeneralCommandType` names.
const GENERAL: &[&str] = &[
    "MoveUp",
    "MoveDown",
    "MoveLeft",
    "MoveRight",
    "PageUp",
    "PageDown",
    "PreviousLetter",
    "NextLetter",
    "ToggleOsd",
    "ToggleContextMenu",
    "Select",
    "Back",
    "TakeScreenshot",
    "SendKey",
    "SendString",
    "GoHome",
    "GoToSettings",
    "VolumeUp",
    "VolumeDown",
    "Mute",
    "Unmute",
    "ToggleMute",
    "SetVolume",
    "SetAudioStreamIndex",
    "SetSubtitleStreamIndex",
    "ToggleFullscreen",
    "DisplayContent",
    "GoToSearch",
    "DisplayMessage",
    "SetRepeatMode",
    "ChannelUp",
    "ChannelDown",
    "Guide",
    "ToggleStats",
    "PlayMediaSource",
    "PlayTrailers",
    "SetShuffleQueue",
    "PlayState",
    "PlayNext",
    "ToggleOsdMenu",
    "Play",
    "SetMaxStreamingBitrate",
    "SetPlaybackOrder",
];
const PLAYSTATE: &[&str] = &[
    "Stop",
    "Pause",
    "Unpause",
    "NextTrack",
    "PreviousTrack",
    "Seek",
    "Rewind",
    "FastForward",
    "PlayPause",
];
const PLAY: &[&str] = &[
    "PlayNow",
    "PlayNext",
    "PlayLast",
    "PlayInstantMix",
    "PlayShuffle",
];

fn canonical(list: &[&'static str], name: &str, field: &str) -> Result<&'static str> {
    list.iter()
        .find(|n| n.eq_ignore_ascii_case(name.trim()))
        .copied()
        .ok_or_else(|| EngineError::invalid(field, format!("unknown value {name:?}")))
}

/// Extra fields of a `Play` message.
#[derive(Debug, Default, Clone)]
pub struct PlayExtras {
    pub start_position_ticks: Option<i64>,
    pub media_source_id: Option<String>,
    pub audio_stream_index: Option<i32>,
    pub subtitle_stream_index: Option<i32>,
    pub start_index: Option<i32>,
}

impl Core {
    /// `Sessions/{id}/Command`: a `GeneralCommand` for the device.
    pub fn remote_command(
        &self,
        s: &Session,
        target: Id,
        name: &str,
        args: std::collections::BTreeMap<String, String>,
    ) -> Result<usize> {
        let name = canonical(GENERAL, name, "Name")?;
        if args.len() > 32 || args.iter().any(|(k, v)| k.len() > 128 || v.len() > 4096) {
            return Err(EngineError::invalid("Arguments", "too large"));
        }
        let data = json!({"Name": name, "ControllingUserId": s.user.id, "Arguments": args});
        self.remote_send(s, target, "GeneralCommand", &data, &[])
    }

    /// `Sessions/{id}/Message`: shown by the client (`DisplayMessage`).
    pub fn remote_message(
        &self,
        s: &Session,
        target: Id,
        header: &str,
        text: &str,
        timeout_ms: Option<i64>,
    ) -> Result<usize> {
        let header = if header.trim().is_empty() {
            "Message from Server"
        } else {
            header
        };
        let mut args = std::collections::BTreeMap::new();
        args.insert("Header".to_owned(), header.to_owned());
        args.insert("Text".to_owned(), text.to_owned());
        if let Some(t) = timeout_ms {
            args.insert("TimeoutMs".to_owned(), t.to_string());
        }
        self.remote_command(s, target, "DisplayMessage", args)
    }

    /// `Sessions/{id}/Viewing`: the client shows this item (`DisplayContent`).
    pub fn remote_viewing(
        &self,
        s: &Session,
        target: Id,
        item_type: &str,
        item_id: &str,
        item_name: &str,
    ) -> Result<usize> {
        let mut args = std::collections::BTreeMap::new();
        args.insert("ItemId".to_owned(), item_id.to_owned());
        args.insert("ItemName".to_owned(), item_name.to_owned());
        args.insert("ItemType".to_owned(), item_type.to_owned());
        self.remote_command(s, target, "DisplayContent", args)
    }

    /// `Sessions/{id}/Playing/{command}`: pause, seek, stop, ... (`Playstate`).
    pub fn remote_playstate(
        &self,
        s: &Session,
        target: Id,
        command: &str,
        seek_ticks: Option<i64>,
    ) -> Result<usize> {
        let command = canonical(PLAYSTATE, command, "Command")?;
        let mut data = json!({"Command": command, "ControllingUserId": s.user.id.to_string()});
        if let Some(t) = seek_ticks {
            data["SeekPositionTicks"] = json!(t);
        }
        self.remote_send(s, target, "Playstate", &data, &[])
    }

    /// `Sessions/{id}/Playing`: start items on the device (`Play`). The items are checked
    /// against the target user's rights.
    pub fn remote_play(
        &self,
        s: &Session,
        target: Id,
        items: &[Id],
        command: &str,
        x: &PlayExtras,
    ) -> Result<usize> {
        let command = canonical(PLAY, command, "PlayCommand")?;
        if items.is_empty() {
            return Err(EngineError::invalid("ItemIds", "no items"));
        }
        let mut data = json!({
            "ItemIds": items, "PlayCommand": command, "ControllingUserId": s.user.id,
        });
        for (k, v) in [
            (
                "StartPositionTicks",
                x.start_position_ticks.map(Value::from),
            ),
            ("MediaSourceId", x.media_source_id.clone().map(Value::from)),
            ("AudioStreamIndex", x.audio_stream_index.map(Value::from)),
            (
                "SubtitleStreamIndex",
                x.subtitle_stream_index.map(Value::from),
            ),
            ("StartIndex", x.start_index.map(Value::from)),
        ] {
            if let Some(v) = v {
                data[k] = v;
            }
        }
        self.remote_send(s, target, "Play", &data, items)
    }
}
